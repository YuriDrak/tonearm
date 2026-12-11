//! The user-facing processing profile: every parameter of every stage, with
//! defaults, ranges and validation. Defaults are our own (UNKNOWNS DSP-01):
//! every stage defaults to neutral, so a fresh profile is bit-perfect.
//!
//! With the `serde` feature a profile serialises to a versioned JSON object
//! (`version` = [`PROFILE_VERSION`]); unknown fields are ignored and missing
//! ones take their defaults, so older profiles keep loading.

use crate::biquad::FilterKind;

/// Format version written into serialised profiles.
pub const PROFILE_VERSION: u32 = 1;
/// Most graphic EQ bands (expert/custom layouts included).
pub const MAX_GRAPHIC_BANDS: usize = 31;
/// Most parametric filters.
pub const MAX_PEQ_FILTERS: usize = 20;

/// A parameter's range for UIs and validation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub step: f32,
}

impl Range {
    const fn new(min: f32, max: f32, default: f32, step: f32) -> Range {
        Range {
            min,
            max,
            default,
            step,
        }
    }
    pub fn contains(&self, v: f32) -> bool {
        v.is_finite() && v >= self.min && v <= self.max
    }
    pub fn clamp(&self, v: f32) -> f32 {
        if v.is_finite() {
            v.clamp(self.min, self.max)
        } else {
            self.default
        }
    }
    /// [`Range::clamp`], then rounded to the nearest `step` from `default`,
    /// so a slider dragged near the default lands exactly on it.
    pub fn snap(&self, v: f32) -> f32 {
        let v = self.clamp(v);
        if self.step <= 0.0 {
            return v;
        }
        let steps = ((v - self.default) / self.step).round();
        (self.default + steps * self.step).clamp(self.min, self.max)
    }
}

/// Ranges of every numeric parameter (our choices, UNKNOWNS DSP-01).
pub mod ranges {
    use super::Range;
    pub const RG_PREAMP_DB: Range = Range::new(-15.0, 15.0, 0.0, 0.5);
    pub const RG_FALLBACK_DB: Range = Range::new(-15.0, 15.0, 0.0, 0.5);
    pub const PREAMP_DB: Range = Range::new(-30.0, 12.0, 0.0, 0.1);
    pub const BAND_GAIN_DB: Range = Range::new(-15.0, 15.0, 0.0, 0.1);
    pub const GRAPHIC_FREQ_HZ: Range = Range::new(16.0, 22_000.0, 1000.0, 1.0);
    pub const PEQ_FREQ_HZ: Range = Range::new(10.0, 22_000.0, 1000.0, 1.0);
    pub const PEQ_GAIN_DB: Range = Range::new(-30.0, 30.0, 0.0, 0.1);
    pub const PEQ_Q: Range = Range::new(0.05, 30.0, 0.707, 0.01);
    pub const SHELF_SLOPE: Range = Range::new(0.1, 1.0, 1.0, 0.05);
    pub const BASS_BOOST: Range = Range::new(0.0, 1.0, 0.0, 0.05);
    pub const TONE_DB: Range = Range::new(-12.0, 12.0, 0.0, 0.5);
    pub const COMP_THRESHOLD_DB: Range = Range::new(-60.0, 0.0, -18.0, 0.5);
    pub const COMP_RATIO: Range = Range::new(1.0, 20.0, 3.0, 0.1);
    pub const KNEE_DB: Range = Range::new(0.0, 24.0, 6.0, 0.5);
    pub const ATTACK_MS: Range = Range::new(0.1, 200.0, 10.0, 0.1);
    pub const RELEASE_MS: Range = Range::new(5.0, 2000.0, 150.0, 1.0);
    pub const GAIN_DB: Range = Range::new(-24.0, 24.0, 0.0, 0.1);
    pub const EXP_THRESHOLD_DB: Range = Range::new(-90.0, -10.0, -50.0, 0.5);
    pub const EXP_RATIO: Range = Range::new(1.0, 10.0, 2.0, 0.1);
    pub const GATE_THRESHOLD_DB: Range = Range::new(-100.0, -20.0, -70.0, 0.5);
    pub const CROSSFEED_HZ: Range = Range::new(300.0, 2000.0, 700.0, 10.0);
    pub const CROSSFEED_DB: Range = Range::new(1.0, 15.0, 6.0, 0.5);
    pub const STRENGTH: Range = Range::new(0.0, 1.0, 0.5, 0.05);
    pub const WIDTH: Range = Range::new(0.0, 2.0, 1.0, 0.05);
    pub const BALANCE: Range = Range::new(-1.0, 1.0, 0.0, 0.05);
    pub const BOOST_MB: Range = Range::new(0.0, 1500.0, 0.0, 50.0);
    pub const CEILING_DB: Range = Range::new(-12.0, 0.0, -1.0, 0.1);
    pub const LIMITER_RELEASE_MS: Range = Range::new(10.0, 1000.0, 80.0, 1.0);
    pub const LOOKAHEAD_MS: Range = Range::new(1.0, 10.0, 5.0, 0.5);
    pub const SPEED: Range = Range::new(0.5, 3.0, 1.0, 0.05);
    pub const PITCH_SEMITONES: Range = Range::new(-12.0, 12.0, 0.0, 0.5);
}

/// ReplayGain source selection (spec A16 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ReplayGainMode {
    #[default]
    Off,
    Track,
    Album,
    /// Album gain when an album is played in order, track gain otherwise.
    Auto,
    PreferAlbum,
    PreferTrack,
}

/// Loudness reference both tag families are normalised to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Normalisation {
    /// ReplayGain 2.0 reference, −18 LUFS.
    #[default]
    Rg2,
    /// EBU R128, −23 LUFS.
    R128,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ReplayGainConfig {
    pub mode: ReplayGainMode,
    /// Added to tagged gains.
    pub preamp_db: f32,
    /// Applied to untagged tracks.
    pub fallback_db: f32,
    /// Lower the gain so the tagged peak does not clip.
    pub prevent_clipping: bool,
    pub target: Normalisation,
}

impl Default for ReplayGainConfig {
    fn default() -> Self {
        ReplayGainConfig {
            mode: ReplayGainMode::Off,
            preamp_db: 0.0,
            fallback_db: 0.0,
            prevent_clipping: true,
            target: Normalisation::Rg2,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct PreampConfig {
    pub gain_db: f32,
    /// When false, `left_db`/`right_db` are added per channel.
    pub linked: bool,
    pub left_db: f32,
    pub right_db: f32,
    /// Lower the preamp by the EQ's highest boost so the EQ cannot clip.
    pub auto: bool,
}

impl Default for PreampConfig {
    fn default() -> Self {
        PreampConfig {
            gain_db: 0.0,
            linked: true,
            left_db: 0.0,
            right_db: 0.0,
            auto: false,
        }
    }
}

/// Graphic EQ band layouts. Centres are ISO 266 preferred frequencies (DSP-06).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum BandLayout {
    Five,
    #[default]
    Ten,
    Fifteen,
    ThirtyOne,
    /// Expert mode: `GraphicEqConfig::freqs`.
    Custom,
}

const FIVE: [f32; 5] = [60.0, 230.0, 910.0, 3600.0, 14_000.0];
const TEN: [f32; 10] = [
    31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16_000.0,
];
const FIFTEEN: [f32; 15] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0,
    10_000.0, 16_000.0,
];
const THIRTY_ONE: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10_000.0, 12_500.0, 16_000.0, 20_000.0,
];

impl BandLayout {
    pub fn centres(self) -> &'static [f32] {
        match self {
            BandLayout::Five => &FIVE,
            BandLayout::Ten | BandLayout::Custom => &TEN,
            BandLayout::Fifteen => &FIFTEEN,
            BandLayout::ThirtyOne => &THIRTY_ONE,
        }
    }

    /// Q matching the band spacing (octaves per band).
    pub fn q(self) -> f32 {
        match self {
            BandLayout::Five => 0.5,
            BandLayout::Ten | BandLayout::Custom => 1.41,
            BandLayout::Fifteen => 2.15,
            BandLayout::ThirtyOne => 4.32,
        }
    }
}

/// Named graphic presets (spec A16 §4), as gains on the 10-band layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicPreset {
    Flat,
    BassBoost,
    BassCut,
    TrebleBoost,
    TrebleCut,
    VocalBoost,
    VocalCut,
    Loudness,
}

impl GraphicPreset {
    pub const ALL: [GraphicPreset; 8] = [
        GraphicPreset::Flat,
        GraphicPreset::BassBoost,
        GraphicPreset::BassCut,
        GraphicPreset::TrebleBoost,
        GraphicPreset::TrebleCut,
        GraphicPreset::VocalBoost,
        GraphicPreset::VocalCut,
        GraphicPreset::Loudness,
    ];

    pub fn name(self) -> &'static str {
        match self {
            GraphicPreset::Flat => "Flat",
            GraphicPreset::BassBoost => "Bass boost",
            GraphicPreset::BassCut => "Bass attenuation",
            GraphicPreset::TrebleBoost => "Treble boost",
            GraphicPreset::TrebleCut => "Treble attenuation",
            GraphicPreset::VocalBoost => "Vocal boost",
            GraphicPreset::VocalCut => "Vocal attenuation",
            GraphicPreset::Loudness => "Loudness",
        }
    }

    /// Gain curve sampled at `freq` (presets are defined on 10 bands and
    /// interpolated on a log axis for other layouts).
    pub fn gain_at(self, freq: f32) -> f32 {
        let g: [f32; 10] = match self {
            GraphicPreset::Flat => [0.0; 10],
            GraphicPreset::BassBoost => [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
            GraphicPreset::BassCut => [-6.0, -5.0, -4.0, -2.0, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
            GraphicPreset::TrebleBoost => [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 2.0, 4.0, 5.0, 6.0],
            GraphicPreset::TrebleCut => [0.0, 0.0, 0.0, 0.0, 0.0, -0.5, -2.0, -4.0, -5.0, -6.0],
            GraphicPreset::VocalBoost => [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 3.0, 1.0, 0.0, -1.0],
            GraphicPreset::VocalCut => [2.0, 2.0, 1.0, -1.0, -3.0, -4.0, -3.0, -1.0, 0.0, 1.0],
            GraphicPreset::Loudness => [6.0, 4.0, 2.0, 0.0, -1.0, -1.0, 0.0, 2.0, 4.0, 5.0],
        };
        let x = freq.max(1.0).log2();
        let pts = TEN.map(f32::log2);
        if x <= pts[0] {
            return g[0];
        }
        for i in 1..10 {
            if x <= pts[i] {
                let t = (x - pts[i - 1]) / (pts[i] - pts[i - 1]);
                return g[i - 1] + (g[i] - g[i - 1]) * t;
            }
        }
        g[9]
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct GraphicEqConfig {
    pub enabled: bool,
    pub layout: BandLayout,
    /// Custom centres (layout `Custom` only); duplicates are ignored.
    pub freqs: Vec<f32>,
    /// One gain per band; missing bands are 0 dB.
    pub gains_db: Vec<f32>,
}

impl Default for GraphicEqConfig {
    fn default() -> Self {
        GraphicEqConfig {
            enabled: false,
            layout: BandLayout::Ten,
            freqs: Vec::new(),
            gains_db: vec![0.0; 10],
        }
    }
}

impl GraphicEqConfig {
    /// Band centres in use (sorted, deduplicated, at most [`MAX_GRAPHIC_BANDS`]).
    pub fn bands(&self) -> Vec<f32> {
        if self.layout != BandLayout::Custom {
            return self.layout.centres().to_vec();
        }
        let mut f: Vec<f32> = self
            .freqs
            .iter()
            .copied()
            .filter(|f| ranges::GRAPHIC_FREQ_HZ.contains(*f))
            .collect();
        f.sort_by(f32::total_cmp);
        f.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        f.truncate(MAX_GRAPHIC_BANDS);
        if f.is_empty() { TEN.to_vec() } else { f }
    }

    /// Q per band for the layout (custom: from the median spacing).
    pub fn q(&self) -> f32 {
        if self.layout != BandLayout::Custom {
            return self.layout.q();
        }
        let b = self.bands();
        if b.len() < 2 {
            return 1.41;
        }
        let octaves = (b[b.len() - 1] / b[0]).log2() / (b.len() - 1) as f32;
        let n = 2f32.powf(octaves.max(0.05));
        (n.sqrt() / (n - 1.0)).clamp(0.3, 20.0)
    }

    /// Changes the layout; gains reset (spec A16 §4).
    pub fn set_layout(&mut self, layout: BandLayout, custom: Vec<f32>) {
        self.layout = layout;
        self.freqs = if layout == BandLayout::Custom {
            custom
        } else {
            Vec::new()
        };
        self.gains_db = vec![0.0; self.bands().len()];
    }

    pub fn apply_preset(&mut self, p: GraphicPreset) {
        self.gains_db = self.bands().iter().map(|&f| p.gain_at(f)).collect();
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct PeqFilter {
    pub enabled: bool,
    pub kind: FilterKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    /// Shelves only: use the RBJ slope S instead of Q.
    pub slope: Option<f32>,
}

impl Default for PeqFilter {
    fn default() -> Self {
        PeqFilter {
            enabled: true,
            kind: FilterKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 0.707,
            slope: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ParametricEqConfig {
    pub enabled: bool,
    pub filters: Vec<PeqFilter>,
}

/// Bass boost and a two-shelf tone control ("bass/tone" stage).
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ToneConfig {
    /// 0..1 → 0..+12 dB low shelf at 90 Hz.
    pub bass_boost: f32,
    /// Low shelf at 150 Hz.
    pub bass_db: f32,
    /// High shelf at 6 kHz.
    pub treble_db: f32,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct CompressorConfig {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub pre_gain_db: f32,
    pub post_gain_db: f32,
}

impl Default for CompressorConfig {
    fn default() -> Self {
        CompressorConfig {
            enabled: false,
            threshold_db: ranges::COMP_THRESHOLD_DB.default,
            ratio: ranges::COMP_RATIO.default,
            knee_db: ranges::KNEE_DB.default,
            attack_ms: ranges::ATTACK_MS.default,
            release_ms: ranges::RELEASE_MS.default,
            pre_gain_db: 0.0,
            post_gain_db: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ExpanderConfig {
    pub enabled: bool,
    pub threshold_db: f32,
    /// Downward expansion 1:N below the threshold.
    pub ratio: f32,
}

impl Default for ExpanderConfig {
    fn default() -> Self {
        ExpanderConfig {
            enabled: false,
            threshold_db: ranges::EXP_THRESHOLD_DB.default,
            ratio: ranges::EXP_RATIO.default,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct GateConfig {
    pub enabled: bool,
    pub threshold_db: f32,
}

impl Default for GateConfig {
    fn default() -> Self {
        GateConfig {
            enabled: false,
            threshold_db: ranges::GATE_THRESHOLD_DB.default,
        }
    }
}

/// Compressor, expander and noise gate share one stereo-linked detector.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DynamicsConfig {
    pub compressor: CompressorConfig,
    pub expander: ExpanderConfig,
    pub gate: GateConfig,
}

impl DynamicsConfig {
    pub fn active(&self) -> bool {
        self.compressor.enabled || self.expander.enabled || self.gate.enabled
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum CrossfeedPreset {
    /// 650 Hz, 9.5 dB.
    Light,
    /// 700 Hz, 6 dB.
    #[default]
    Medium,
    /// 700 Hz, 4.5 dB.
    Strong,
    Custom,
}

impl CrossfeedPreset {
    /// (cutoff Hz, feed level dB) for the named presets.
    pub fn values(self) -> Option<(f32, f32)> {
        match self {
            CrossfeedPreset::Light => Some((650.0, 9.5)),
            CrossfeedPreset::Medium => Some((700.0, 6.0)),
            CrossfeedPreset::Strong => Some((700.0, 4.5)),
            CrossfeedPreset::Custom => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct CrossfeedConfig {
    pub enabled: bool,
    pub preset: CrossfeedPreset,
    /// Used with `Custom`.
    pub cutoff_hz: f32,
    /// How much lower the crossfed signal is at low frequencies (dB).
    pub feed_db: f32,
}

impl Default for CrossfeedConfig {
    fn default() -> Self {
        CrossfeedConfig {
            enabled: false,
            preset: CrossfeedPreset::Medium,
            cutoff_hz: ranges::CROSSFEED_HZ.default,
            feed_db: ranges::CROSSFEED_DB.default,
        }
    }
}

impl CrossfeedConfig {
    pub fn effective(&self) -> (f32, f32) {
        self.preset.values().unwrap_or((
            ranges::CROSSFEED_HZ.clamp(self.cutoff_hz),
            ranges::CROSSFEED_DB.clamp(self.feed_db),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum VirtualizerMode {
    #[default]
    Off,
    /// Headphones.
    Binaural,
    /// Speakers.
    Transaural,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SpatialConfig {
    pub crossfeed: CrossfeedConfig,
    pub virtualizer: VirtualizerMode,
    pub virtualizer_strength: f32,
    /// Mid/side width: 0 = mono, 1 = unchanged, 2 = twice the side signal.
    pub width: f32,
    pub mono: bool,
    /// −1 = left only, 0 = centre, +1 = right only.
    pub balance: f32,
}

impl Default for SpatialConfig {
    fn default() -> Self {
        SpatialConfig {
            crossfeed: CrossfeedConfig::default(),
            virtualizer: VirtualizerMode::Off,
            virtualizer_strength: ranges::STRENGTH.default,
            width: 1.0,
            mono: false,
            balance: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct LimiterConfig {
    pub enabled: bool,
    /// True-peak ceiling (dBTP).
    pub ceiling_db: f32,
    pub release_ms: f32,
    pub lookahead_ms: f32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        LimiterConfig {
            enabled: false,
            ceiling_db: ranges::CEILING_DB.default,
            release_ms: ranges::LIMITER_RELEASE_MS.default,
            lookahead_ms: ranges::LOOKAHEAD_MS.default,
        }
    }
}

/// One output's processing profile.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DspConfig {
    pub version: u32,
    pub replaygain: ReplayGainConfig,
    pub preamp: PreampConfig,
    pub graphic: GraphicEqConfig,
    pub parametric: ParametricEqConfig,
    pub tone: ToneConfig,
    pub dynamics: DynamicsConfig,
    pub spatial: SpatialConfig,
    /// Volume boost in millibels (spec A16 §4); out-of-range peaks are soft-clipped.
    pub boost_mb: f32,
    pub limiter: LimiterConfig,
}

impl Default for DspConfig {
    fn default() -> Self {
        DspConfig {
            version: PROFILE_VERSION,
            replaygain: ReplayGainConfig::default(),
            preamp: PreampConfig::default(),
            graphic: GraphicEqConfig::default(),
            parametric: ParametricEqConfig::default(),
            tone: ToneConfig::default(),
            dynamics: DynamicsConfig::default(),
            spatial: SpatialConfig::default(),
            boost_mb: 0.0,
            limiter: LimiterConfig::default(),
        }
    }
}

/// A parameter outside its range.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub field: String,
    pub value: f32,
    pub range: Range,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} = {} is outside {}..{}",
            self.field, self.value, self.range.min, self.range.max
        )
    }
}

struct Checker {
    issues: Vec<Issue>,
    fix: bool,
}

impl Checker {
    fn f(&mut self, field: &str, v: &mut f32, r: Range) {
        if !r.contains(*v) {
            self.issues.push(Issue {
                field: field.to_owned(),
                value: *v,
                range: r,
            });
            if self.fix {
                *v = r.clamp(*v);
            }
        }
    }
}

impl DspConfig {
    /// Parameters outside their ranges (empty when valid).
    pub fn validate(&self) -> Vec<Issue> {
        let mut c = self.clone();
        c.check(false)
    }

    /// A copy with every parameter clamped into range and lists truncated.
    pub fn clamped(&self) -> DspConfig {
        let mut c = self.clone();
        c.check(true);
        c
    }

    fn check(&mut self, fix: bool) -> Vec<Issue> {
        use ranges as r;
        let mut k = Checker {
            issues: Vec::new(),
            fix,
        };
        k.f(
            "replaygain.preamp_db",
            &mut self.replaygain.preamp_db,
            r::RG_PREAMP_DB,
        );
        k.f(
            "replaygain.fallback_db",
            &mut self.replaygain.fallback_db,
            r::RG_FALLBACK_DB,
        );
        k.f("preamp.gain_db", &mut self.preamp.gain_db, r::PREAMP_DB);
        k.f("preamp.left_db", &mut self.preamp.left_db, r::PREAMP_DB);
        k.f("preamp.right_db", &mut self.preamp.right_db, r::PREAMP_DB);
        for (i, g) in self.graphic.gains_db.iter_mut().enumerate() {
            k.f(&format!("graphic.gains_db[{i}]"), g, r::BAND_GAIN_DB);
        }
        for (i, f) in self.graphic.freqs.iter_mut().enumerate() {
            k.f(&format!("graphic.freqs[{i}]"), f, r::GRAPHIC_FREQ_HZ);
        }
        if fix {
            self.graphic.gains_db.truncate(MAX_GRAPHIC_BANDS);
            self.parametric.filters.truncate(MAX_PEQ_FILTERS);
        }
        for (i, p) in self.parametric.filters.iter_mut().enumerate() {
            k.f(
                &format!("parametric[{i}].freq_hz"),
                &mut p.freq_hz,
                r::PEQ_FREQ_HZ,
            );
            k.f(
                &format!("parametric[{i}].gain_db"),
                &mut p.gain_db,
                r::PEQ_GAIN_DB,
            );
            k.f(&format!("parametric[{i}].q"), &mut p.q, r::PEQ_Q);
            if let Some(s) = &mut p.slope {
                k.f(&format!("parametric[{i}].slope"), s, r::SHELF_SLOPE);
            }
        }
        k.f("tone.bass_boost", &mut self.tone.bass_boost, r::BASS_BOOST);
        k.f("tone.bass_db", &mut self.tone.bass_db, r::TONE_DB);
        k.f("tone.treble_db", &mut self.tone.treble_db, r::TONE_DB);
        let d = &mut self.dynamics;
        k.f(
            "compressor.threshold_db",
            &mut d.compressor.threshold_db,
            r::COMP_THRESHOLD_DB,
        );
        k.f("compressor.ratio", &mut d.compressor.ratio, r::COMP_RATIO);
        k.f("compressor.knee_db", &mut d.compressor.knee_db, r::KNEE_DB);
        k.f(
            "compressor.attack_ms",
            &mut d.compressor.attack_ms,
            r::ATTACK_MS,
        );
        k.f(
            "compressor.release_ms",
            &mut d.compressor.release_ms,
            r::RELEASE_MS,
        );
        k.f(
            "compressor.pre_gain_db",
            &mut d.compressor.pre_gain_db,
            r::GAIN_DB,
        );
        k.f(
            "compressor.post_gain_db",
            &mut d.compressor.post_gain_db,
            r::GAIN_DB,
        );
        k.f(
            "expander.threshold_db",
            &mut d.expander.threshold_db,
            r::EXP_THRESHOLD_DB,
        );
        k.f("expander.ratio", &mut d.expander.ratio, r::EXP_RATIO);
        k.f(
            "gate.threshold_db",
            &mut d.gate.threshold_db,
            r::GATE_THRESHOLD_DB,
        );
        let s = &mut self.spatial;
        k.f(
            "crossfeed.cutoff_hz",
            &mut s.crossfeed.cutoff_hz,
            r::CROSSFEED_HZ,
        );
        k.f(
            "crossfeed.feed_db",
            &mut s.crossfeed.feed_db,
            r::CROSSFEED_DB,
        );
        k.f(
            "virtualizer_strength",
            &mut s.virtualizer_strength,
            r::STRENGTH,
        );
        k.f("width", &mut s.width, r::WIDTH);
        k.f("balance", &mut s.balance, r::BALANCE);
        k.f("boost_mb", &mut self.boost_mb, r::BOOST_MB);
        k.f(
            "limiter.ceiling_db",
            &mut self.limiter.ceiling_db,
            r::CEILING_DB,
        );
        k.f(
            "limiter.release_ms",
            &mut self.limiter.release_ms,
            r::LIMITER_RELEASE_MS,
        );
        k.f(
            "limiter.lookahead_ms",
            &mut self.limiter.lookahead_ms,
            r::LOOKAHEAD_MS,
        );
        k.issues
    }

    /// True when every stage is neutral (the chain is bit-perfect).
    pub fn is_neutral(&self) -> bool {
        crate::chain::Plan::compile(self, 48_000, false).is_neutral()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_valid_and_neutral() {
        let c = DspConfig::default();
        assert!(c.validate().is_empty());
        assert!(c.is_neutral());
    }

    #[test]
    fn clamping_fixes_ranges() {
        let mut c = DspConfig::default();
        c.preamp.gain_db = 99.0;
        c.spatial.width = f32::NAN;
        assert_eq!(c.validate().len(), 2);
        let k = c.clamped();
        assert_eq!(k.preamp.gain_db, ranges::PREAMP_DB.max);
        assert_eq!(k.spatial.width, 1.0);
        assert!(k.validate().is_empty());
    }

    #[test]
    fn custom_bands_dedup_and_limit() {
        let mut g = GraphicEqConfig::default();
        g.set_layout(BandLayout::Custom, vec![100.0, 100.2, 50.0, 5.0, 1000.0]);
        assert_eq!(g.bands(), vec![50.0, 100.0, 1000.0]);
        assert_eq!(g.gains_db.len(), 3);
        g.set_layout(BandLayout::ThirtyOne, vec![]);
        assert_eq!(g.bands().len(), 31);
        g.apply_preset(GraphicPreset::BassBoost);
        assert!(g.gains_db[0] > 5.0 && g.gains_db[30] == 0.0);
    }
}

#[cfg(all(test, feature = "serde"))]
mod serde_tests {
    use super::*;

    #[test]
    fn roundtrip_and_tolerant_loading() {
        let mut c = DspConfig::default();
        c.graphic.enabled = true;
        c.graphic.gains_db[2] = 3.5;
        c.parametric.filters.push(PeqFilter {
            kind: FilterKind::HighShelf,
            slope: Some(0.7),
            ..PeqFilter::default()
        });
        let json = serde_json::to_string(&c).unwrap();
        let back: DspConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
        // Old/partial profiles load with defaults; unknown fields are ignored.
        let partial: DspConfig =
            serde_json::from_str(r#"{"version":1,"boost_mb":300,"future_stage":{}}"#).unwrap();
        assert_eq!(partial.boost_mb, 300.0);
        assert_eq!(partial.limiter, LimiterConfig::default());
    }
}
