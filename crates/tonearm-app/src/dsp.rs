//! Audio-processing facade (spec A16): per-output profiles, named profiles,
//! global bypass, AutoEQ import, the EQ curve for UIs, speed/pitch, skip
//! silence, transitions and the output format. Every change is validated,
//! stored and applied to the engine without a gap.

use crate::{AppCore, AppError, Result};
use tonearm_core::dsp::autoeq;
use tonearm_core::dsp::config::ranges;
use tonearm_core::dsp::output_format::OutputFormat;
use tonearm_core::dsp::{DspConfig, eq};
use tonearm_core::settings::{self, FadeCurve, SkipSilence, TransitionSettings};
use tonearm_library::{Database, DspProfile, OutputDsp};
use tonearm_playback::{Curve, Transitions};

/// Whether the active output's settings match a named profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileStatus {
    NotSaved,
    Saved,
    Modified,
}

/// Everything a DSP screen shows.
#[derive(Debug, Clone, PartialEq)]
pub struct DspState {
    pub output_key: String,
    pub output_label: String,
    pub config: DspConfig,
    pub profile_id: Option<i64>,
    pub profile_name: Option<String>,
    pub status: ProfileStatus,
    /// Bypass for this output only.
    pub output_bypass: bool,
    pub global_bypass: bool,
    pub speed: f32,
    pub pitch: f32,
    pub skip_silence: SkipSilence,
    pub transitions: TransitionSettings,
    pub output_format: OutputFormat,
}

/// Result of an AutoEQ import.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportReport {
    pub filters: usize,
    pub graphic_points: usize,
    pub preamp_db: f32,
    /// One line per skipped or adjusted line: "line N: message".
    pub issues: Vec<String>,
}

/// The engine's transition settings for the stored ones.
pub fn transitions(t: &TransitionSettings) -> Transitions {
    let c = |c: FadeCurve| match c {
        FadeCurve::Disabled => Curve::Disabled,
        FadeCurve::Linear => Curve::Linear,
        FadeCurve::Smooth => Curve::Smooth,
        FadeCurve::Bungee => Curve::Bungee,
        FadeCurve::Flat => Curve::Flat,
    };
    Transitions {
        crossfade: t.crossfade,
        fade_out_ms: t.fade_out_ms,
        fade_in_ms: t.fade_in_ms,
        out_curve: c(t.out_curve),
        in_curve: c(t.in_curve),
        transport_fade_ms: t.transport_fade_ms,
        smart: t.smart,
    }
}

/// The working settings of `key` (defaults for an output never seen).
pub(crate) fn output_settings(db: &Database, key: &str) -> Result<OutputDsp> {
    Ok(db.output_dsp(key)?.unwrap_or_else(|| OutputDsp {
        output_key: key.to_owned(),
        label: key.to_owned(),
        config: DspConfig::default(),
        profile_id: None,
        bypass: false,
    }))
}

/// Engine-side processing for the stored state: (profile, bypass).
pub(crate) fn startup_dsp(db: &Database) -> Result<(DspConfig, bool)> {
    let key = db.setting(&settings::DSP_ACTIVE_OUTPUT)?;
    let o = output_settings(db, &key)?;
    let bypass = o.bypass || db.setting(&settings::DSP_GLOBAL_BYPASS)?;
    Ok((o.config, bypass))
}

/// The EQ response (dB) at `points` log-spaced frequencies, 20 Hz–20 kHz.
pub fn eq_curve(cfg: &DspConfig, points: usize) -> Vec<(f32, f32)> {
    eq::response_curve(cfg, 44_100, points.clamp(2, 2048))
}

impl AppCore {
    fn active_output(&self) -> Result<OutputDsp> {
        let key = self.db.setting(&settings::DSP_ACTIVE_OUTPUT)?;
        output_settings(&self.db, &key)
    }

    fn apply_dsp(&self, o: &OutputDsp) -> Result<()> {
        let global = self.db.setting(&settings::DSP_GLOBAL_BYPASS)?;
        self.player.set_dsp(&o.config, o.bypass || global);
        Ok(())
    }

    pub fn dsp_state(&self) -> Result<DspState> {
        let o = self.active_output()?;
        let profile = match o.profile_id {
            Some(id) => self.db.dsp_profile(id)?,
            None => None,
        };
        let status = match &profile {
            None => ProfileStatus::NotSaved,
            Some(p) if p.config == o.config.clamped() => ProfileStatus::Saved,
            Some(_) => ProfileStatus::Modified,
        };
        Ok(DspState {
            output_key: o.output_key,
            output_label: o.label,
            config: o.config,
            profile_id: profile.as_ref().map(|p| p.id),
            profile_name: profile.map(|p| p.name),
            status,
            output_bypass: o.bypass,
            global_bypass: self.db.setting(&settings::DSP_GLOBAL_BYPASS)?,
            speed: ranges::SPEED.snap(self.db.setting(&settings::PLAYBACK_SPEED)?),
            pitch: ranges::PITCH_SEMITONES.snap(self.db.setting(&settings::PLAYBACK_PITCH)?),
            skip_silence: self.db.setting(&settings::DSP_SKIP_SILENCE)?,
            transitions: self.db.setting(&settings::PLAYBACK_TRANSITIONS)?,
            output_format: self.db.setting(&settings::OUTPUT_FORMAT)?,
        })
    }

    /// The platform reports which output is active (speaker, wired, a
    /// Bluetooth or USB device…); its own settings apply at once.
    pub fn set_dsp_output(&self, key: &str, label: &str) -> Result<DspState> {
        if key.is_empty() {
            return Err(AppError::Invalid("empty output key".into()));
        }
        self.db
            .set_setting(&settings::DSP_ACTIVE_OUTPUT, &key.to_owned())?;
        let mut o = output_settings(&self.db, key)?;
        if o.label != label && !label.is_empty() {
            o.label = label.to_owned();
            self.db.set_output_dsp(&o)?;
        }
        self.apply_dsp(&o)?;
        self.dsp_state()
    }

    /// Replaces the active output's profile (values are clamped into range).
    pub fn set_dsp_config(&self, cfg: &DspConfig) -> Result<DspState> {
        let mut o = self.active_output()?;
        o.config = cfg.clamped();
        self.db.set_output_dsp(&o)?;
        self.apply_dsp(&o)?;
        self.dsp_state()
    }

    pub fn set_output_bypass(&self, bypass: bool) -> Result<DspState> {
        let mut o = self.active_output()?;
        o.bypass = bypass;
        self.db.set_output_dsp(&o)?;
        self.apply_dsp(&o)?;
        self.dsp_state()
    }

    pub fn set_global_bypass(&self, bypass: bool) -> Result<DspState> {
        self.db.set_setting(&settings::DSP_GLOBAL_BYPASS, &bypass)?;
        self.apply_dsp(&self.active_output()?)?;
        self.dsp_state()
    }

    /// "Reset": every parameter back to its (neutral) default.
    pub fn reset_dsp(&self) -> Result<DspState> {
        self.set_dsp_config(&DspConfig::default())
    }

    pub fn dsp_profiles(&self) -> Result<Vec<DspProfile>> {
        Ok(self.db.dsp_profiles()?)
    }

    /// "Save as": stores the active settings under `name` and links them.
    pub fn save_dsp_profile_as(&self, name: &str) -> Result<DspState> {
        let name = name.trim();
        if name.is_empty() || name.len() > 100 {
            return Err(AppError::Invalid(
                "profile name must be 1–100 characters".into(),
            ));
        }
        let mut o = self.active_output()?;
        let id = self.db.save_dsp_profile(name, &o.config)?;
        o.profile_id = Some(id);
        self.db.set_output_dsp(&o)?;
        self.dsp_state()
    }

    /// "Save": updates the loaded profile with the active settings.
    pub fn save_dsp_profile(&self) -> Result<DspState> {
        let o = self.active_output()?;
        let Some(id) = o.profile_id else {
            return Err(AppError::Invalid("no profile loaded; use Save as".into()));
        };
        self.db.update_dsp_profile(id, &o.config)?;
        self.dsp_state()
    }

    /// "Load": copies a named profile into the active output.
    pub fn load_dsp_profile(&self, id: i64) -> Result<DspState> {
        let p = self
            .db
            .dsp_profile(id)?
            .ok_or_else(|| AppError::Invalid(format!("no profile {id}")))?;
        let mut o = self.active_output()?;
        o.config = p.config;
        o.profile_id = Some(id);
        self.db.set_output_dsp(&o)?;
        self.apply_dsp(&o)?;
        self.dsp_state()
    }

    pub fn rename_dsp_profile(&self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::Invalid("empty profile name".into()));
        }
        Ok(self.db.rename_dsp_profile(id, name)?)
    }

    pub fn delete_dsp_profile(&self, id: i64) -> Result<DspState> {
        self.db.delete_dsp_profile(id)?;
        self.dsp_state()
    }

    /// Imports an AutoEQ `ParametricEQ.txt` or `GraphicEQ.txt` into the
    /// active output (other stages unchanged).
    pub fn import_autoeq(&self, text: &str) -> Result<(ImportReport, DspState)> {
        let imported = autoeq::parse(text);
        if imported.filters.is_empty() && imported.graphic_points.is_empty() {
            let why = imported
                .issues
                .first()
                .map(|i| format!("line {}: {}", i.line, i.message))
                .unwrap_or_else(|| "no filters found".into());
            return Err(AppError::Invalid(format!("not an AutoEQ file ({why})")));
        }
        let mut cfg = self.active_output()?.config;
        imported.apply_to(&mut cfg);
        let report = ImportReport {
            filters: imported.filters.len(),
            graphic_points: imported.graphic_points.len(),
            preamp_db: imported.preamp_db,
            issues: imported
                .issues
                .iter()
                .map(|i| format!("line {}: {}", i.line, i.message))
                .collect(),
        };
        let state = self.set_dsp_config(&cfg)?;
        Ok((report, state))
    }

    pub fn set_playback_speed(&self, speed: f32, pitch_semitones: f32) -> Result<DspState> {
        // Snapped to the slider steps: a value a hair off neutral (1.0028×)
        // would engage the time-stretch on every track for no audible change.
        let speed = ranges::SPEED.snap(speed);
        let pitch = ranges::PITCH_SEMITONES.snap(pitch_semitones);
        self.db.set_setting(&settings::PLAYBACK_SPEED, &speed)?;
        self.db.set_setting(&settings::PLAYBACK_PITCH, &pitch)?;
        self.player.set_tempo(speed, pitch);
        self.dsp_state()
    }

    pub fn set_skip_silence(&self, mode: SkipSilence) -> Result<DspState> {
        self.db.set_setting(&settings::DSP_SKIP_SILENCE, &mode)?;
        self.player.set_skip_silence(mode);
        self.dsp_state()
    }

    pub fn set_transition_settings(&self, t: &TransitionSettings) -> Result<DspState> {
        self.db.set_setting(&settings::PLAYBACK_TRANSITIONS, t)?;
        self.player.set_transitions(transitions(t));
        self.dsp_state()
    }

    /// Stored now; used when the output is next opened (app start).
    pub fn set_output_format(&self, f: &OutputFormat) -> Result<DspState> {
        self.db.set_setting(&settings::OUTPUT_FORMAT, f)?;
        self.dsp_state()
    }
}
