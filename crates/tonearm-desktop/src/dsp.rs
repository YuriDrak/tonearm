//! Sound page controller: turns [`DspState`] into the `DspUi` global and UI
//! edits (by key) back into facade calls. Every edit applies at once.

use crate::{AppWindow, ChoiceParam, DspSection, DspUi, EqBand, FlagParam, NumParam, PeqRow};
use crate::{State, model};
use slint::{ComponentHandle, Model, ModelRc, SharedString};
use std::sync::Arc;
use tonearm_app::dsp::{DspState, ProfileStatus, eq_curve};
use tonearm_core::dsp::biquad::FilterKind;
use tonearm_core::dsp::config::{
    BandLayout, CrossfeedPreset, DspConfig, GraphicPreset, Normalisation, PeqFilter, Range,
    ReplayGainMode, VirtualizerMode, ranges,
};
use tonearm_core::dsp::output_format::{ResamplerQuality, SampleFormat};
use tonearm_core::settings::{FadeCurve, SkipSilence};

const RG_MODES: [(ReplayGainMode, &str); 6] = [
    (ReplayGainMode::Off, "Off"),
    (ReplayGainMode::Track, "Track"),
    (ReplayGainMode::Album, "Album"),
    (ReplayGainMode::Auto, "Auto (album when in order)"),
    (ReplayGainMode::PreferAlbum, "Prefer album"),
    (ReplayGainMode::PreferTrack, "Prefer track"),
];
const LAYOUTS: [BandLayout; 4] = [
    BandLayout::Five,
    BandLayout::Ten,
    BandLayout::Fifteen,
    BandLayout::ThirtyOne,
];
const XF: [(CrossfeedPreset, &str); 4] = [
    (CrossfeedPreset::Light, "Light (650 Hz, 9.5 dB)"),
    (CrossfeedPreset::Medium, "Medium (700 Hz, 6 dB)"),
    (CrossfeedPreset::Strong, "Strong (700 Hz, 4.5 dB)"),
    (CrossfeedPreset::Custom, "Custom"),
];
const VIRT: [(VirtualizerMode, &str); 3] = [
    (VirtualizerMode::Off, "Off"),
    (VirtualizerMode::Binaural, "Headphones"),
    (VirtualizerMode::Transaural, "Speakers"),
];
const SKIP: [(SkipSilence, &str); 3] = [
    (SkipSilence::Off, "Off"),
    (SkipSilence::On, "On"),
    (SkipSilence::AudiobooksOnly, "Audiobooks only"),
];
const CURVES: [(FadeCurve, &str); 5] = [
    (FadeCurve::Disabled, "None"),
    (FadeCurve::Linear, "Linear"),
    (FadeCurve::Smooth, "Smooth"),
    (FadeCurve::Bungee, "Bungee"),
    (FadeCurve::Flat, "Flat"),
];
const RESAMPLER: [(ResamplerQuality, &str); 3] = [
    (ResamplerQuality::Low, "Low (fast)"),
    (ResamplerQuality::Medium, "Medium"),
    (ResamplerQuality::High, "High"),
];
const FORMATS: [(SampleFormat, &str); 5] = [
    (SampleFormat::Auto, "Device default"),
    (SampleFormat::F32, "32-bit float"),
    (SampleFormat::I16, "16-bit"),
    (SampleFormat::I24, "24-bit"),
    (SampleFormat::I32, "32-bit"),
];
const MAX_RATES: [(Option<u32>, &str); 5] = [
    (None, "No limit"),
    (Some(48_000), "48 kHz"),
    (Some(96_000), "96 kHz"),
    (Some(192_000), "192 kHz"),
    (Some(384_000), "384 kHz"),
];

fn index_of<T: PartialEq + Copy>(table: &[(T, &str)], v: T) -> i32 {
    table.iter().position(|(t, _)| *t == v).unwrap_or(0) as i32
}

fn names<T>(table: &[(T, &str)]) -> ModelRc<SharedString> {
    model(table.iter().map(|(_, n)| SharedString::from(*n)).collect())
}

fn flag(key: &str, label: &str, value: bool) -> FlagParam {
    FlagParam {
        key: key.into(),
        label: label.into(),
        value,
    }
}

fn choice<T: PartialEq + Copy>(key: &str, label: &str, table: &[(T, &str)], v: T) -> ChoiceParam {
    ChoiceParam {
        key: key.into(),
        label: label.into(),
        options: names(table),
        index: index_of(table, v),
    }
}

fn num(key: &str, label: &str, value: f32, r: Range, unit: &str, decimals: i32) -> NumParam {
    NumParam {
        key: key.into(),
        label: label.into(),
        value,
        min: r.min,
        max: r.max,
        step: r.step,
        unit: unit.into(),
        decimals,
    }
}

fn section(
    title: &str,
    note: &str,
    flags: Vec<FlagParam>,
    choices: Vec<ChoiceParam>,
    nums: Vec<NumParam>,
) -> DspSection {
    DspSection {
        title: title.into(),
        note: note.into(),
        flags: model(flags),
        choices: model(choices),
        nums: model(nums),
    }
}

const fn range(min: f32, max: f32, step: f32) -> Range {
    Range {
        min,
        max,
        default: min,
        step,
    }
}

/// Every stage other than the two EQs, in signal order.
pub(crate) fn sections(s: &DspState) -> Vec<DspSection> {
    let c = &s.config;
    let t = &s.transitions;
    let f = &s.output_format;
    vec![
        section(
            "ReplayGain",
            "Evens out loudness between tracks using their ReplayGain or R128 tags.",
            vec![flag(
                "rg.clip",
                "Prevent clipping",
                c.replaygain.prevent_clipping,
            )],
            vec![
                choice("rg.mode", "Mode", &RG_MODES, c.replaygain.mode),
                choice(
                    "rg.target",
                    "Reference",
                    &[
                        (Normalisation::Rg2, "ReplayGain 2.0 (−18 LUFS)"),
                        (Normalisation::R128, "EBU R128 (−23 LUFS)"),
                    ],
                    c.replaygain.target,
                ),
            ],
            vec![
                num(
                    "rg.preamp",
                    "Preamp (tagged)",
                    c.replaygain.preamp_db,
                    ranges::RG_PREAMP_DB,
                    "dB",
                    1,
                ),
                num(
                    "rg.fallback",
                    "Untagged tracks",
                    c.replaygain.fallback_db,
                    ranges::RG_FALLBACK_DB,
                    "dB",
                    1,
                ),
            ],
        ),
        section(
            "Preamp",
            "Auto lowers the level by the equalizer's highest boost so it cannot clip.",
            vec![
                flag("pre.auto", "Auto", c.preamp.auto),
                flag("pre.linked", "Same for both channels", c.preamp.linked),
            ],
            vec![],
            if c.preamp.linked {
                vec![num(
                    "pre.gain",
                    "Gain",
                    c.preamp.gain_db,
                    ranges::PREAMP_DB,
                    "dB",
                    1,
                )]
            } else {
                vec![
                    num(
                        "pre.gain",
                        "Gain",
                        c.preamp.gain_db,
                        ranges::PREAMP_DB,
                        "dB",
                        1,
                    ),
                    num(
                        "pre.left",
                        "Left",
                        c.preamp.left_db,
                        ranges::PREAMP_DB,
                        "dB",
                        1,
                    ),
                    num(
                        "pre.right",
                        "Right",
                        c.preamp.right_db,
                        ranges::PREAMP_DB,
                        "dB",
                        1,
                    ),
                ]
            },
        ),
        section(
            "Bass & tone",
            "",
            vec![],
            vec![],
            vec![
                num(
                    "tone.boost",
                    "Bass boost",
                    c.tone.bass_boost * 100.0,
                    range(0.0, 100.0, 5.0),
                    "%",
                    0,
                ),
                num(
                    "tone.bass",
                    "Bass",
                    c.tone.bass_db,
                    ranges::TONE_DB,
                    "dB",
                    1,
                ),
                num(
                    "tone.treble",
                    "Treble",
                    c.tone.treble_db,
                    ranges::TONE_DB,
                    "dB",
                    1,
                ),
            ],
        ),
        section(
            "Compressor",
            "",
            vec![flag("comp.on", "On", c.dynamics.compressor.enabled)],
            vec![],
            vec![
                num(
                    "comp.threshold",
                    "Threshold",
                    c.dynamics.compressor.threshold_db,
                    ranges::COMP_THRESHOLD_DB,
                    "dB",
                    1,
                ),
                num(
                    "comp.ratio",
                    "Ratio",
                    c.dynamics.compressor.ratio,
                    ranges::COMP_RATIO,
                    ": 1",
                    1,
                ),
                num(
                    "comp.knee",
                    "Knee",
                    c.dynamics.compressor.knee_db,
                    ranges::KNEE_DB,
                    "dB",
                    1,
                ),
                num(
                    "comp.attack",
                    "Attack",
                    c.dynamics.compressor.attack_ms,
                    ranges::ATTACK_MS,
                    "ms",
                    1,
                ),
                num(
                    "comp.release",
                    "Release",
                    c.dynamics.compressor.release_ms,
                    ranges::RELEASE_MS,
                    "ms",
                    0,
                ),
                num(
                    "comp.pre",
                    "Input gain",
                    c.dynamics.compressor.pre_gain_db,
                    ranges::GAIN_DB,
                    "dB",
                    1,
                ),
                num(
                    "comp.post",
                    "Makeup gain",
                    c.dynamics.compressor.post_gain_db,
                    ranges::GAIN_DB,
                    "dB",
                    1,
                ),
            ],
        ),
        section(
            "Expander & gate",
            "",
            vec![
                flag("exp.on", "Expander", c.dynamics.expander.enabled),
                flag("gate.on", "Gate", c.dynamics.gate.enabled),
            ],
            vec![],
            vec![
                num(
                    "exp.threshold",
                    "Expander threshold",
                    c.dynamics.expander.threshold_db,
                    ranges::EXP_THRESHOLD_DB,
                    "dB",
                    1,
                ),
                num(
                    "exp.ratio",
                    "Expander ratio",
                    c.dynamics.expander.ratio,
                    ranges::EXP_RATIO,
                    ": 1",
                    1,
                ),
                num(
                    "gate.threshold",
                    "Gate threshold",
                    c.dynamics.gate.threshold_db,
                    ranges::GATE_THRESHOLD_DB,
                    "dB",
                    1,
                ),
            ],
        ),
        section(
            "Crossfeed & stereo",
            "Crossfeed blends a little of each channel into the other for easier headphone listening.",
            vec![
                flag("xf.on", "Crossfeed", c.spatial.crossfeed.enabled),
                flag("mono", "Mono", c.spatial.mono),
            ],
            vec![
                choice(
                    "xf.preset",
                    "Crossfeed level",
                    &XF,
                    c.spatial.crossfeed.preset,
                ),
                choice("virt", "Virtualizer", &VIRT, c.spatial.virtualizer),
            ],
            {
                let mut v = Vec::new();
                if c.spatial.crossfeed.preset == CrossfeedPreset::Custom {
                    v.push(num(
                        "xf.cutoff",
                        "Crossfeed cutoff",
                        c.spatial.crossfeed.cutoff_hz,
                        ranges::CROSSFEED_HZ,
                        "Hz",
                        0,
                    ));
                    v.push(num(
                        "xf.feed",
                        "Crossfeed level",
                        c.spatial.crossfeed.feed_db,
                        ranges::CROSSFEED_DB,
                        "dB",
                        1,
                    ));
                }
                v.push(num(
                    "virt.strength",
                    "Virtualizer strength",
                    c.spatial.virtualizer_strength * 100.0,
                    range(0.0, 100.0, 5.0),
                    "%",
                    0,
                ));
                v.push(num(
                    "width",
                    "Stereo width",
                    c.spatial.width * 100.0,
                    range(0.0, 200.0, 5.0),
                    "%",
                    0,
                ));
                v.push(num(
                    "balance",
                    "Balance (L–R)",
                    c.spatial.balance * 100.0,
                    range(-100.0, 100.0, 5.0),
                    "",
                    0,
                ));
                v
            },
        ),
        section(
            "Volume boost & limiter",
            "The limiter keeps true peaks under the ceiling; boost is soft-clipped.",
            vec![flag("lim.on", "Limiter", c.limiter.enabled)],
            vec![],
            vec![
                num(
                    "boost",
                    "Volume boost",
                    c.boost_mb / 100.0,
                    range(0.0, 15.0, 0.5),
                    "dB",
                    1,
                ),
                num(
                    "lim.ceiling",
                    "Ceiling",
                    c.limiter.ceiling_db,
                    ranges::CEILING_DB,
                    "dBTP",
                    1,
                ),
                num(
                    "lim.release",
                    "Release",
                    c.limiter.release_ms,
                    ranges::LIMITER_RELEASE_MS,
                    "ms",
                    0,
                ),
                num(
                    "lim.lookahead",
                    "Lookahead",
                    c.limiter.lookahead_ms,
                    ranges::LOOKAHEAD_MS,
                    "ms",
                    1,
                ),
            ],
        ),
        section(
            "Speed, pitch & silence",
            "",
            vec![],
            vec![choice("skip", "Skip silence", &SKIP, s.skip_silence)],
            vec![
                num("speed", "Speed", s.speed, ranges::SPEED, "×", 2),
                num(
                    "pitch",
                    "Pitch",
                    s.pitch,
                    ranges::PITCH_SEMITONES,
                    "semitones",
                    1,
                ),
            ],
        ),
        section(
            "Transitions",
            "Smart fades skip the silence at track edges when crossfading.",
            vec![
                flag("tr.crossfade", "Crossfade", t.crossfade),
                flag("tr.smart", "Smart fades", t.smart),
            ],
            vec![
                choice("tr.in", "Fade-in curve", &CURVES, t.in_curve),
                choice("tr.out", "Fade-out curve", &CURVES, t.out_curve),
            ],
            vec![
                num(
                    "tr.fadein",
                    "Fade in",
                    t.fade_in_ms as f32 / 1000.0,
                    range(0.0, 20.0, 0.5),
                    "s",
                    1,
                ),
                num(
                    "tr.fadeout",
                    "Fade out",
                    t.fade_out_ms as f32 / 1000.0,
                    range(0.0, 20.0, 0.5),
                    "s",
                    1,
                ),
                num(
                    "tr.transport",
                    "Pause/seek fade",
                    t.transport_fade_ms as f32,
                    range(0.0, 500.0, 2.0),
                    "ms",
                    0,
                ),
            ],
        ),
        section(
            "Output",
            "Takes effect the next time Tonearm starts.",
            vec![],
            vec![
                choice("out.format", "Sample format", &FORMATS, f.sample_format),
                choice("out.maxrate", "Maximum rate", &MAX_RATES, f.max_rate),
                choice(
                    "out.resampler",
                    "Resampler quality",
                    &RESAMPLER,
                    f.resampler,
                ),
            ],
            vec![],
        ),
    ]
}

/// Position of `hz` on the 20 Hz–20 kHz log axis of the curve (0–1).
fn log_x(hz: f32) -> f32 {
    let (lo, hi) = (20f32.log10(), 20_000f32.log10());
    ((hz.max(20.0).log10() - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// The curve closed along the 0 dB line, for the filled area.
pub(crate) fn curve_fill(curve: &str) -> String {
    if curve.is_empty() {
        return String::new();
    }
    format!("{curve} L 1000 150 L 0 150 Z")
}

/// The response curve as an SVG path in a 1000 × 300 box (±15 dB).
pub(crate) fn curve_path(cfg: &DspConfig) -> String {
    let pts = eq_curve(cfg, 200);
    let (lo, hi) = (20f32.log10(), 20_000f32.log10());
    let mut p = String::new();
    for (i, (hz, db)) in pts.iter().enumerate() {
        let x = (hz.log10() - lo) / (hi - lo) * 1000.0;
        let y = 150.0 - db.clamp(-15.0, 15.0) * 10.0;
        p.push_str(&format!(
            "{} {x:.1} {y:.1} ",
            if i == 0 { "M" } else { "L" }
        ));
    }
    p
}

fn fmt_num(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn bands(c: &DspConfig) -> Vec<EqBand> {
    c.graphic
        .bands()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let label = if *f >= 1000.0 {
                format!("{}k", fmt_num(f / 1000.0))
            } else {
                fmt_num(*f)
            };
            EqBand {
                freq: if *f >= 1000.0 {
                    format!("{label}Hz")
                } else {
                    format!("{label} Hz")
                }
                .into(),
                label: label.into(),
                gain: c.graphic.gains_db.get(i).copied().unwrap_or(0.0),
                x: log_x(*f),
            }
        })
        .collect()
}

fn peq_rows(c: &DspConfig) -> Vec<PeqRow> {
    c.parametric
        .filters
        .iter()
        .map(|f| PeqRow {
            enabled: f.enabled,
            kind: FilterKind::ALL
                .iter()
                .position(|k| *k == f.kind)
                .unwrap_or(0) as i32,
            freq: fmt_num(f.freq_hz).into(),
            gain: fmt_num(f.gain_db).into(),
            q: fmt_num(f.q).into(),
        })
        .collect()
}

fn profile_text(s: &DspState) -> String {
    let base = match (&s.profile_name, s.status) {
        (None, _) | (_, ProfileStatus::NotSaved) => "Unsaved settings".to_owned(),
        (Some(n), ProfileStatus::Saved) => format!("Profile: {n}"),
        (Some(n), ProfileStatus::Modified) => format!("Profile: {n} (modified)"),
    };
    if s.global_bypass || s.output_bypass {
        format!("{base} · bypassed")
    } else {
        base
    }
}

/// Light refresh after a slider edit: the curve and header only, so the
/// widget being dragged is not rebuilt.
fn apply_light(w: &AppWindow, s: &DspState) {
    let g = w.global::<DspUi>();
    let curve = curve_path(&s.config);
    g.set_curve_fill(curve_fill(&curve).into());
    g.set_curve(curve.into());
    g.set_profile_text(profile_text(s).into());
}

/// Full refresh (load, reset, import, output switch, structural edits).
pub(crate) fn apply(st: &State, w: &AppWindow, s: &DspState) {
    let g = w.global::<DspUi>();
    let profiles = st.core.dsp_profiles().unwrap_or_default();
    g.set_output_label(s.output_label.clone().into());
    g.set_profile_names(model(
        profiles.iter().map(|p| p.name.clone().into()).collect(),
    ));
    g.set_profile_index(
        s.profile_id
            .and_then(|id| profiles.iter().position(|p| p.id == id))
            .map_or(-1, |i| i as i32),
    );
    g.set_global_bypass(s.global_bypass);
    g.set_output_bypass(s.output_bypass);
    g.set_graphic_enabled(s.config.graphic.enabled);
    g.set_layout_index(
        LAYOUTS
            .iter()
            .position(|l| *l == s.config.graphic.layout)
            .map_or(1, |i| i as i32),
    );
    g.set_band_min(ranges::BAND_GAIN_DB.min);
    g.set_band_max(ranges::BAND_GAIN_DB.max);
    g.set_bands(model(bands(&s.config)));
    g.set_peq_enabled(s.config.parametric.enabled);
    g.set_peq(model(peq_rows(&s.config)));
    g.set_sections(model(sections(s)));
    apply_light(w, s);
}

fn pick<T: Copy>(table: &[(T, &str)], i: i32) -> Option<T> {
    usize::try_from(i)
        .ok()
        .and_then(|i| table.get(i))
        .map(|(t, _)| *t)
}

/// Applies a slider edit.
fn set_num(st: &State, key: &str, v: f32) -> tonearm_app::Result<DspState> {
    let core = &st.core;
    let s = core.dsp_state()?;
    let mut c = s.config.clone();
    let mut t = s.transitions;
    match key {
        "speed" => return core.set_playback_speed(v, s.pitch),
        "pitch" => return core.set_playback_speed(s.speed, v),
        "tr.fadein" => t.fade_in_ms = (v * 1000.0).round() as u32,
        "tr.fadeout" => t.fade_out_ms = (v * 1000.0).round() as u32,
        "tr.transport" => t.transport_fade_ms = v.round() as u32,
        "rg.preamp" => c.replaygain.preamp_db = v,
        "rg.fallback" => c.replaygain.fallback_db = v,
        "pre.gain" => c.preamp.gain_db = v,
        "pre.left" => c.preamp.left_db = v,
        "pre.right" => c.preamp.right_db = v,
        "tone.boost" => c.tone.bass_boost = v / 100.0,
        "tone.bass" => c.tone.bass_db = v,
        "tone.treble" => c.tone.treble_db = v,
        "comp.threshold" => c.dynamics.compressor.threshold_db = v,
        "comp.ratio" => c.dynamics.compressor.ratio = v,
        "comp.knee" => c.dynamics.compressor.knee_db = v,
        "comp.attack" => c.dynamics.compressor.attack_ms = v,
        "comp.release" => c.dynamics.compressor.release_ms = v,
        "comp.pre" => c.dynamics.compressor.pre_gain_db = v,
        "comp.post" => c.dynamics.compressor.post_gain_db = v,
        "exp.threshold" => c.dynamics.expander.threshold_db = v,
        "exp.ratio" => c.dynamics.expander.ratio = v,
        "gate.threshold" => c.dynamics.gate.threshold_db = v,
        "xf.cutoff" => c.spatial.crossfeed.cutoff_hz = v,
        "xf.feed" => c.spatial.crossfeed.feed_db = v,
        "virt.strength" => c.spatial.virtualizer_strength = v / 100.0,
        "width" => c.spatial.width = v / 100.0,
        "balance" => c.spatial.balance = v / 100.0,
        "boost" => c.boost_mb = v * 100.0,
        "lim.ceiling" => c.limiter.ceiling_db = v,
        "lim.release" => c.limiter.release_ms = v,
        "lim.lookahead" => c.limiter.lookahead_ms = v,
        _ => {
            tracing::warn!(key, "unknown DSP parameter");
            return Ok(s);
        }
    }
    if t != s.transitions {
        return core.set_transition_settings(&t);
    }
    core.set_dsp_config(&c)
}

fn set_flag(st: &State, key: &str, v: bool) -> tonearm_app::Result<DspState> {
    let core = &st.core;
    let s = core.dsp_state()?;
    let mut c = s.config.clone();
    let mut t = s.transitions;
    match key {
        "global-bypass" => return core.set_global_bypass(v),
        "output-bypass" => return core.set_output_bypass(v),
        "tr.crossfade" => t.crossfade = v,
        "tr.smart" => t.smart = v,
        "graphic.enabled" => c.graphic.enabled = v,
        "peq.enabled" => c.parametric.enabled = v,
        "rg.clip" => c.replaygain.prevent_clipping = v,
        "pre.auto" => c.preamp.auto = v,
        "pre.linked" => c.preamp.linked = v,
        "comp.on" => c.dynamics.compressor.enabled = v,
        "exp.on" => c.dynamics.expander.enabled = v,
        "gate.on" => c.dynamics.gate.enabled = v,
        "xf.on" => c.spatial.crossfeed.enabled = v,
        "mono" => c.spatial.mono = v,
        "lim.on" => c.limiter.enabled = v,
        _ => {
            tracing::warn!(key, "unknown DSP switch");
            return Ok(s);
        }
    }
    if t != s.transitions {
        return core.set_transition_settings(&t);
    }
    core.set_dsp_config(&c)
}

fn set_choice(st: &State, key: &str, i: i32) -> tonearm_app::Result<DspState> {
    let core = &st.core;
    let s = core.dsp_state()?;
    let mut c = s.config.clone();
    let mut t = s.transitions;
    let mut f = s.output_format.clone();
    match key {
        "rg.mode" => c.replaygain.mode = pick(&RG_MODES, i).unwrap_or_default(),
        "rg.target" => {
            c.replaygain.target = if i == 1 {
                Normalisation::R128
            } else {
                Normalisation::Rg2
            }
        }
        "xf.preset" => c.spatial.crossfeed.preset = pick(&XF, i).unwrap_or_default(),
        "virt" => c.spatial.virtualizer = pick(&VIRT, i).unwrap_or_default(),
        "skip" => return core.set_skip_silence(pick(&SKIP, i).unwrap_or_default()),
        "tr.in" => t.in_curve = pick(&CURVES, i).unwrap_or_default(),
        "tr.out" => t.out_curve = pick(&CURVES, i).unwrap_or_default(),
        "out.format" => f.sample_format = pick(&FORMATS, i).unwrap_or_default(),
        "out.maxrate" => f.max_rate = pick(&MAX_RATES, i).flatten(),
        "out.resampler" => f.resampler = pick(&RESAMPLER, i).unwrap_or_default(),
        _ => {
            tracing::warn!(key, "unknown DSP choice");
            return Ok(s);
        }
    }
    if f != s.output_format {
        return core.set_output_format(&f);
    }
    if t != s.transitions {
        return core.set_transition_settings(&t);
    }
    core.set_dsp_config(&c)
}

fn edit_config(
    st: &State,
    f: impl FnOnce(&mut DspConfig) -> Result<(), String>,
) -> Result<DspState, String> {
    let mut c = st.core.dsp_state().map_err(|e| e.to_string())?.config;
    f(&mut c)?;
    st.core.set_dsp_config(&c).map_err(|e| e.to_string())
}

/// Wires the `DspUi` callbacks.
pub(crate) fn wire(st: &Arc<State>, w: &AppWindow) {
    let g = w.global::<DspUi>();
    g.set_preset_names(model(
        GraphicPreset::ALL
            .iter()
            .map(|p| SharedString::from(p.name()))
            .collect(),
    ));
    g.set_peq_kinds(model(
        FilterKind::ALL
            .iter()
            .map(|k| SharedString::from(kind_label(*k)))
            .collect(),
    ));

    // `full`: rebuild the whole page (structural edits); otherwise only the
    // curve and header change, so the widget being dragged stays put.
    fn handler<A: 'static>(
        st: &Arc<State>,
        w: &AppWindow,
        full: impl Fn(&A) -> bool + 'static,
        f: impl Fn(&State, &A) -> Result<DspState, String> + 'static,
    ) -> impl Fn(A) + 'static {
        let st = st.clone();
        let ui = w.as_weak();
        move |a| {
            let Some(w) = ui.upgrade() else { return };
            match f(&st, &a) {
                Ok(s) if full(&a) => apply(&st, &w, &s),
                Ok(s) => apply_light(&w, &s),
                Err(e) => {
                    w.set_status(e.into());
                    if let Ok(s) = st.core.dsp_state() {
                        apply(&st, &w, &s);
                    }
                }
            }
        }
    }
    let e = |r: tonearm_app::Result<DspState>| r.map_err(|e| e.to_string());

    let h = handler(
        st,
        w,
        |_| false,
        move |st, (k, v): &(SharedString, f32)| e(set_num(st, k, *v)),
    );
    g.on_num(move |k, v| h((k, v)));
    // Switches can show or hide parameters (e.g. linked preamp).
    let h = handler(
        st,
        w,
        |_| true,
        move |st, (k, v): &(SharedString, bool)| e(set_flag(st, k, *v)),
    );
    g.on_flag(move |k, v| h((k, v)));
    let h = handler(
        st,
        w,
        |_| true,
        move |st, (k, i): &(SharedString, i32)| e(set_choice(st, k, *i)),
    );
    g.on_choice(move |k, i| h((k, i)));

    let h = handler(
        st,
        w,
        |_| false,
        |st, (i, v): &(i32, f32)| {
            let (i, v) = (*i as usize, *v);
            edit_config(st, |c| {
                if c.graphic.gains_db.len() <= i {
                    c.graphic.gains_db.resize(i + 1, 0.0);
                }
                c.graphic.gains_db[i] = v;
                Ok(())
            })
        },
    );
    let ui = w.as_weak();
    g.on_band(move |i, v| {
        h((i, v));
        // Keep the handle where it was released: only this row changes, so
        // the band being edited is not rebuilt.
        if let Some(w) = ui.upgrade() {
            let rows = w.global::<DspUi>().get_bands();
            if let Some(mut r) = rows.row_data(i as usize) {
                r.gain = v;
                rows.set_row_data(i as usize, r);
            }
        }
    });
    let h = handler(
        st,
        w,
        |_| true,
        |st, _: &()| {
            edit_config(st, |c| {
                c.graphic.gains_db.iter_mut().for_each(|g| *g = 0.0);
                Ok(())
            })
        },
    );
    g.on_eq_flat(move || h(()));
    let h = handler(
        st,
        w,
        |_| true,
        |st, i: &i32| {
            let layout = *LAYOUTS.get(*i as usize).ok_or("no such layout")?;
            edit_config(st, |c| {
                c.graphic.set_layout(layout, Vec::new());
                Ok(())
            })
        },
    );
    g.on_layout(h);
    let h = handler(
        st,
        w,
        |_| true,
        |st, i: &i32| {
            let p = *GraphicPreset::ALL
                .get(*i as usize)
                .ok_or("no such preset")?;
            edit_config(st, |c| {
                c.graphic.apply_preset(p);
                c.graphic.enabled = true;
                Ok(())
            })
        },
    );
    g.on_preset(h);

    let h = handler(
        st,
        w,
        |_| false,
        |st, (i, v): &(i32, bool)| {
            let (i, v) = (*i as usize, *v);
            edit_config(st, |c| {
                c.parametric
                    .filters
                    .get_mut(i)
                    .ok_or("no such filter")?
                    .enabled = v;
                Ok(())
            })
        },
    );
    g.on_peq_flag(move |i, v| h((i, v)));
    let h = handler(
        st,
        w,
        |_| true,
        |st, (i, k): &(i32, i32)| {
            let (i, k) = (*i as usize, *k as usize);
            edit_config(st, |c| {
                let f = c.parametric.filters.get_mut(i).ok_or("no such filter")?;
                f.kind = *FilterKind::ALL.get(k).ok_or("no such filter type")?;
                Ok(())
            })
        },
    );
    g.on_peq_kind(move |i, k| h((i, k)));
    let h = handler(
        st,
        w,
        |_| true,
        |st, (i, field, text): &(i32, SharedString, SharedString)| {
            let i = *i as usize;
            let v: f32 = text
                .trim()
                .trim_end_matches(|c: char| c.is_alphabetic())
                .trim()
                .parse()
                .map_err(|_| format!("\"{text}\" is not a number"))?;
            edit_config(st, |c| {
                let f = c.parametric.filters.get_mut(i).ok_or("no such filter")?;
                match field.as_str() {
                    "freq" => f.freq_hz = ranges::PEQ_FREQ_HZ.clamp(v),
                    "gain" => f.gain_db = ranges::PEQ_GAIN_DB.clamp(v),
                    _ => f.q = ranges::PEQ_Q.clamp(v),
                }
                Ok(())
            })
        },
    );
    g.on_peq_edit(move |i, f, t| h((i, f, t)));
    let h = handler(
        st,
        w,
        |_| true,
        |st, _: &()| {
            edit_config(st, |c| {
                if c.parametric.filters.len() >= tonearm_core::dsp::config::MAX_PEQ_FILTERS {
                    return Err("at most 20 filters".into());
                }
                c.parametric.filters.push(PeqFilter::default());
                c.parametric.enabled = true;
                Ok(())
            })
        },
    );
    g.on_peq_add(move || h(()));
    let h = handler(
        st,
        w,
        |_| true,
        |st, i: &i32| {
            let i = *i as usize;
            edit_config(st, |c| {
                if i < c.parametric.filters.len() {
                    c.parametric.filters.remove(i);
                }
                Ok(())
            })
        },
    );
    g.on_peq_remove(h);

    let profile_id = |st: &State, i: i32| -> Result<i64, String> {
        let p = st.core.dsp_profiles().map_err(|e| e.to_string())?;
        usize::try_from(i)
            .ok()
            .and_then(|i| p.get(i))
            .map(|p| p.id)
            .ok_or_else(|| "choose a profile first".to_owned())
    };
    let h = handler(
        st,
        w,
        |_| true,
        move |st, i: &i32| e(st.core.load_dsp_profile(profile_id(st, *i)?)),
    );
    g.on_load_profile(h);
    let h = handler(
        st,
        w,
        |_| true,
        move |st, i: &i32| e(st.core.delete_dsp_profile(profile_id(st, *i)?)),
    );
    g.on_delete_profile(h);
    let h = handler(
        st,
        w,
        |_| true,
        move |st, _: &()| e(st.core.save_dsp_profile()),
    );
    g.on_save_profile(move || h(()));
    let h = handler(
        st,
        w,
        |_| true,
        move |st, n: &SharedString| e(st.core.save_dsp_profile_as(n)),
    );
    g.on_save_profile_as(h);
    let h = handler(st, w, |_| true, move |st, _: &()| e(st.core.reset_dsp()));
    g.on_reset(move || h(()));

    let ui = w.as_weak();
    let st2 = st.clone();
    g.on_import_autoeq(move |path| {
        let Some(w) = ui.upgrade() else { return };
        let path = path.trim().trim_matches('"').to_owned();
        let res = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {path}: {e}"))
            .and_then(|text| st2.core.import_autoeq(&text).map_err(|e| e.to_string()));
        match res {
            Ok((r, s)) => {
                apply(&st2, &w, &s);
                let what = if r.filters > 0 {
                    format!("{} filters", r.filters)
                } else {
                    format!("{} graphic points", r.graphic_points)
                };
                let mut msg = format!("Imported {what}, preamp {} dB", fmt_num(r.preamp_db));
                if !r.issues.is_empty() {
                    msg.push_str(&format!(
                        "; {} lines skipped ({})",
                        r.issues.len(),
                        r.issues[0]
                    ));
                }
                w.set_status(msg.into());
            }
            Err(e) => w.set_status(e.into()),
        }
    });
}

fn kind_label(k: FilterKind) -> &'static str {
    match k {
        FilterKind::Peaking => "Peak",
        FilterKind::LowShelf => "Low shelf",
        FilterKind::HighShelf => "High shelf",
        FilterKind::LowPass => "Low pass",
        FilterKind::HighPass => "High pass",
        FilterKind::BandPass => "Band pass",
        FilterKind::Notch => "Notch",
        FilterKind::AllPass => "All pass",
    }
}
