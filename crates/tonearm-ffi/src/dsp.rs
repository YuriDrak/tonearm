//! Audio processing (A16) over UniFFI: the profile types are the core's own,
//! mirrored with `uniffi::remote` so Kotlin gets typed records.

use crate::{Core, CoreError, failed};
use tonearm_app::dsp::{DspState, ImportReport as AppImport, ProfileStatus};
use tonearm_core::dsp::biquad::FilterKind;
use tonearm_core::dsp::config::{
    BandLayout, CompressorConfig, CrossfeedConfig, CrossfeedPreset, DspConfig, DynamicsConfig,
    ExpanderConfig, GateConfig, GraphicEqConfig, GraphicPreset, LimiterConfig, Normalisation,
    ParametricEqConfig, PeqFilter, PreampConfig, Range, ReplayGainConfig, ReplayGainMode,
    SpatialConfig, ToneConfig, VirtualizerMode, ranges,
};
use tonearm_core::dsp::output_format::{OutputFormat, ResamplerQuality, SampleFormat};
use tonearm_core::settings::{FadeCurve, SkipSilence, TransitionSettings};

#[uniffi::remote(Enum)]
pub enum ReplayGainMode {
    Off,
    Track,
    Album,
    Auto,
    PreferAlbum,
    PreferTrack,
}

#[uniffi::remote(Enum)]
pub enum Normalisation {
    Rg2,
    R128,
}

#[uniffi::remote(Record)]
pub struct ReplayGainConfig {
    pub mode: ReplayGainMode,
    pub preamp_db: f32,
    pub fallback_db: f32,
    pub prevent_clipping: bool,
    pub target: Normalisation,
}

#[uniffi::remote(Record)]
pub struct PreampConfig {
    pub gain_db: f32,
    pub linked: bool,
    pub left_db: f32,
    pub right_db: f32,
    pub auto: bool,
}

#[uniffi::remote(Enum)]
pub enum BandLayout {
    Five,
    Ten,
    Fifteen,
    ThirtyOne,
    Custom,
}

#[uniffi::remote(Enum)]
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

#[uniffi::remote(Record)]
pub struct GraphicEqConfig {
    pub enabled: bool,
    pub layout: BandLayout,
    pub freqs: Vec<f32>,
    pub gains_db: Vec<f32>,
}

#[uniffi::remote(Enum)]
pub enum FilterKind {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
    AllPass,
}

#[uniffi::remote(Record)]
pub struct PeqFilter {
    pub enabled: bool,
    pub kind: FilterKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    pub slope: Option<f32>,
}

#[uniffi::remote(Record)]
pub struct ParametricEqConfig {
    pub enabled: bool,
    pub filters: Vec<PeqFilter>,
}

#[uniffi::remote(Record)]
pub struct ToneConfig {
    pub bass_boost: f32,
    pub bass_db: f32,
    pub treble_db: f32,
}

#[uniffi::remote(Record)]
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

#[uniffi::remote(Record)]
pub struct ExpanderConfig {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
}

#[uniffi::remote(Record)]
pub struct GateConfig {
    pub enabled: bool,
    pub threshold_db: f32,
}

#[uniffi::remote(Record)]
pub struct DynamicsConfig {
    pub compressor: CompressorConfig,
    pub expander: ExpanderConfig,
    pub gate: GateConfig,
}

#[uniffi::remote(Enum)]
pub enum CrossfeedPreset {
    Light,
    Medium,
    Strong,
    Custom,
}

#[uniffi::remote(Record)]
pub struct CrossfeedConfig {
    pub enabled: bool,
    pub preset: CrossfeedPreset,
    pub cutoff_hz: f32,
    pub feed_db: f32,
}

#[uniffi::remote(Enum)]
pub enum VirtualizerMode {
    Off,
    Binaural,
    Transaural,
}

#[uniffi::remote(Record)]
pub struct SpatialConfig {
    pub crossfeed: CrossfeedConfig,
    pub virtualizer: VirtualizerMode,
    pub virtualizer_strength: f32,
    pub width: f32,
    pub mono: bool,
    pub balance: f32,
}

#[uniffi::remote(Record)]
pub struct LimiterConfig {
    pub enabled: bool,
    pub ceiling_db: f32,
    pub release_ms: f32,
    pub lookahead_ms: f32,
}

#[uniffi::remote(Record)]
pub struct DspConfig {
    pub version: u32,
    pub replaygain: ReplayGainConfig,
    pub preamp: PreampConfig,
    pub graphic: GraphicEqConfig,
    pub parametric: ParametricEqConfig,
    pub tone: ToneConfig,
    pub dynamics: DynamicsConfig,
    pub spatial: SpatialConfig,
    pub boost_mb: f32,
    pub limiter: LimiterConfig,
}

#[uniffi::remote(Enum)]
pub enum ResamplerQuality {
    Low,
    Medium,
    High,
}

#[uniffi::remote(Enum)]
pub enum SampleFormat {
    Auto,
    F32,
    I16,
    I24,
    I32,
}

#[uniffi::remote(Record)]
pub struct OutputFormat {
    pub max_rate: Option<u32>,
    pub fixed_rate: Option<u32>,
    pub sample_format: SampleFormat,
    pub resampler: ResamplerQuality,
}

#[uniffi::remote(Enum)]
pub enum SkipSilence {
    Off,
    On,
    AudiobooksOnly,
}

#[uniffi::remote(Enum)]
pub enum FadeCurve {
    Disabled,
    Linear,
    Smooth,
    Bungee,
    Flat,
}

#[uniffi::remote(Record)]
pub struct TransitionSettings {
    pub crossfade: bool,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    pub in_curve: FadeCurve,
    pub out_curve: FadeCurve,
    pub transport_fade_ms: u32,
    pub smart: bool,
}

#[uniffi::remote(Enum)]
pub enum ProfileStatus {
    NotSaved,
    Saved,
    Modified,
}

#[uniffi::remote(Record)]
pub struct DspState {
    pub output_key: String,
    pub output_label: String,
    pub config: DspConfig,
    pub profile_id: Option<i64>,
    pub profile_name: Option<String>,
    pub status: ProfileStatus,
    pub output_bypass: bool,
    pub global_bypass: bool,
    pub speed: f32,
    pub pitch: f32,
    pub skip_silence: SkipSilence,
    pub transitions: TransitionSettings,
    pub output_format: OutputFormat,
}

#[uniffi::remote(Record)]
pub struct Range {
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub step: f32,
}

/// A named profile in the profile list.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DspProfileItem {
    pub id: i64,
    pub name: String,
}

/// One point of the EQ response curve.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CurvePoint {
    pub hz: f32,
    pub db: f32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ImportReport {
    pub filters: u32,
    pub graphic_points: u32,
    pub preamp_db: f32,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ImportResult {
    pub report: ImportReport,
    pub state: DspState,
}

/// Every parameter range, for sliders (min, max, default, step).
#[derive(Debug, Clone, uniffi::Record)]
pub struct DspRanges {
    pub rg_preamp_db: Range,
    pub rg_fallback_db: Range,
    pub preamp_db: Range,
    pub band_gain_db: Range,
    pub graphic_freq_hz: Range,
    pub peq_freq_hz: Range,
    pub peq_gain_db: Range,
    pub peq_q: Range,
    pub shelf_slope: Range,
    pub bass_boost: Range,
    pub tone_db: Range,
    pub comp_threshold_db: Range,
    pub comp_ratio: Range,
    pub knee_db: Range,
    pub attack_ms: Range,
    pub release_ms: Range,
    pub gain_db: Range,
    pub exp_threshold_db: Range,
    pub exp_ratio: Range,
    pub gate_threshold_db: Range,
    pub crossfeed_hz: Range,
    pub crossfeed_db: Range,
    pub strength: Range,
    pub width: Range,
    pub balance: Range,
    pub boost_mb: Range,
    pub ceiling_db: Range,
    pub limiter_release_ms: Range,
    pub lookahead_ms: Range,
    pub speed: Range,
    pub pitch_semitones: Range,
    pub max_peq_filters: u32,
}

#[uniffi::export]
pub fn dsp_ranges() -> DspRanges {
    use ranges::*;
    DspRanges {
        rg_preamp_db: RG_PREAMP_DB,
        rg_fallback_db: RG_FALLBACK_DB,
        preamp_db: PREAMP_DB,
        band_gain_db: BAND_GAIN_DB,
        graphic_freq_hz: GRAPHIC_FREQ_HZ,
        peq_freq_hz: PEQ_FREQ_HZ,
        peq_gain_db: PEQ_GAIN_DB,
        peq_q: PEQ_Q,
        shelf_slope: SHELF_SLOPE,
        bass_boost: BASS_BOOST,
        tone_db: TONE_DB,
        comp_threshold_db: COMP_THRESHOLD_DB,
        comp_ratio: COMP_RATIO,
        knee_db: KNEE_DB,
        attack_ms: ATTACK_MS,
        release_ms: RELEASE_MS,
        gain_db: GAIN_DB,
        exp_threshold_db: EXP_THRESHOLD_DB,
        exp_ratio: EXP_RATIO,
        gate_threshold_db: GATE_THRESHOLD_DB,
        crossfeed_hz: CROSSFEED_HZ,
        crossfeed_db: CROSSFEED_DB,
        strength: STRENGTH,
        width: WIDTH,
        balance: BALANCE,
        boost_mb: BOOST_MB,
        ceiling_db: CEILING_DB,
        limiter_release_ms: LIMITER_RELEASE_MS,
        lookahead_ms: LOOKAHEAD_MS,
        speed: SPEED,
        pitch_semitones: PITCH_SEMITONES,
        max_peq_filters: tonearm_core::dsp::config::MAX_PEQ_FILTERS as u32,
    }
}

/// The default (neutral, bit-perfect) profile.
#[uniffi::export]
pub fn dsp_default_config() -> DspConfig {
    DspConfig::default()
}

/// EQ response (graphic + parametric + tone + preamp) at `points` log-spaced
/// frequencies, 20 Hz–20 kHz. Pure and cheap: call on every edit.
#[uniffi::export]
pub fn dsp_eq_curve(config: DspConfig, points: u32) -> Vec<CurvePoint> {
    tonearm_app::dsp::eq_curve(&config, points as usize)
        .into_iter()
        .map(|(hz, db)| CurvePoint { hz, db })
        .collect()
}

/// Centre frequencies of the graphic EQ bands.
#[uniffi::export]
pub fn dsp_graphic_bands(graphic: GraphicEqConfig) -> Vec<f32> {
    graphic.bands()
}

/// Switches the graphic layout (gains reset to 0 dB).
#[uniffi::export]
pub fn dsp_set_graphic_layout(
    mut graphic: GraphicEqConfig,
    layout: BandLayout,
    custom: Vec<f32>,
) -> GraphicEqConfig {
    graphic.set_layout(layout, custom);
    graphic
}

#[uniffi::export]
pub fn dsp_apply_graphic_preset(
    mut graphic: GraphicEqConfig,
    preset: GraphicPreset,
) -> GraphicEqConfig {
    graphic.apply_preset(preset);
    graphic
}

#[uniffi::export]
pub fn dsp_graphic_preset_name(preset: GraphicPreset) -> String {
    preset.name().to_owned()
}

/// Validation messages for a profile (empty = valid).
#[uniffi::export]
pub fn dsp_validate(config: DspConfig) -> Vec<String> {
    config
        .validate()
        .into_iter()
        .map(|i| i.to_string())
        .collect()
}

fn import_report(r: AppImport) -> ImportReport {
    ImportReport {
        filters: r.filters as u32,
        graphic_points: r.graphic_points as u32,
        preamp_db: r.preamp_db,
        issues: r.issues,
    }
}

#[uniffi::export]
impl Core {
    pub fn dsp_state(&self) -> Result<DspState, CoreError> {
        self.app().dsp_state().map_err(failed)
    }

    /// The active output changed (speaker, wired, Bluetooth, USB…): `key`
    /// is stable per device, `label` is shown to the user.
    pub fn set_dsp_output(&self, key: String, label: String) -> Result<DspState, CoreError> {
        self.app().set_dsp_output(&key, &label).map_err(failed)
    }

    pub fn set_dsp_config(&self, config: DspConfig) -> Result<DspState, CoreError> {
        self.app().set_dsp_config(&config).map_err(failed)
    }

    pub fn set_output_bypass(&self, bypass: bool) -> Result<DspState, CoreError> {
        self.app().set_output_bypass(bypass).map_err(failed)
    }

    pub fn set_global_bypass(&self, bypass: bool) -> Result<DspState, CoreError> {
        self.app().set_global_bypass(bypass).map_err(failed)
    }

    pub fn reset_dsp(&self) -> Result<DspState, CoreError> {
        self.app().reset_dsp().map_err(failed)
    }

    pub fn dsp_profiles(&self) -> Result<Vec<DspProfileItem>, CoreError> {
        Ok(self
            .app()
            .dsp_profiles()
            .map_err(failed)?
            .into_iter()
            .map(|p| DspProfileItem {
                id: p.id,
                name: p.name,
            })
            .collect())
    }

    pub fn save_dsp_profile_as(&self, name: String) -> Result<DspState, CoreError> {
        self.app().save_dsp_profile_as(&name).map_err(failed)
    }

    pub fn save_dsp_profile(&self) -> Result<DspState, CoreError> {
        self.app().save_dsp_profile().map_err(failed)
    }

    pub fn load_dsp_profile(&self, id: i64) -> Result<DspState, CoreError> {
        self.app().load_dsp_profile(id).map_err(failed)
    }

    pub fn rename_dsp_profile(&self, id: i64, name: String) -> Result<(), CoreError> {
        self.app().rename_dsp_profile(id, &name).map_err(failed)
    }

    pub fn delete_dsp_profile(&self, id: i64) -> Result<DspState, CoreError> {
        self.app().delete_dsp_profile(id).map_err(failed)
    }

    /// Imports an AutoEQ ParametricEQ.txt or GraphicEQ.txt.
    pub fn import_autoeq(&self, text: String) -> Result<ImportResult, CoreError> {
        let (r, state) = self.app().import_autoeq(&text).map_err(failed)?;
        Ok(ImportResult {
            report: import_report(r),
            state,
        })
    }

    pub fn set_playback_speed(&self, speed: f32, pitch: f32) -> Result<DspState, CoreError> {
        self.app().set_playback_speed(speed, pitch).map_err(failed)
    }

    pub fn set_skip_silence(&self, mode: SkipSilence) -> Result<DspState, CoreError> {
        self.app().set_skip_silence(mode).map_err(failed)
    }

    pub fn set_transition_settings(
        &self,
        transitions: TransitionSettings,
    ) -> Result<DspState, CoreError> {
        self.app()
            .set_transition_settings(&transitions)
            .map_err(failed)
    }

    pub fn set_output_format(&self, format: OutputFormat) -> Result<DspState, CoreError> {
        self.app().set_output_format(&format).map_err(failed)
    }
}
