//! DSP through the binding API, as the Android app uses it.

use tonearm_core::dsp::config::{BandLayout, GraphicPreset};
use tonearm_ffi::Core;
use tonearm_ffi::dsp::*;
use tonearm_playback::output::NullOutput;

#[test]
fn dsp_round_trip_through_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_string_lossy().into_owned();
    let c = Core::open_with(data.clone(), Box::new(NullOutput::new(48_000))).unwrap();

    let r = dsp_ranges();
    assert_eq!((r.speed.min, r.speed.max), (0.5, 3.0));

    c.set_dsp_output("bt:00:11".into(), "Earbuds".into())
        .unwrap();
    let mut cfg = dsp_default_config();
    cfg.graphic.enabled = true;
    cfg.graphic = dsp_set_graphic_layout(cfg.graphic, BandLayout::ThirtyOne, vec![]);
    assert_eq!(dsp_graphic_bands(cfg.graphic.clone()).len(), 31);
    cfg.graphic = dsp_apply_graphic_preset(cfg.graphic, GraphicPreset::BassBoost);
    assert!(dsp_validate(cfg.clone()).is_empty());
    let curve = dsp_eq_curve(cfg.clone(), 100);
    assert_eq!(curve.len(), 100);
    assert!(curve[0].db > curve[99].db, "bass boost");

    let s = c.set_dsp_config(cfg.clone()).unwrap();
    assert_eq!(s.output_label, "Earbuds");
    let s = c.save_dsp_profile_as("Bass".into()).unwrap();
    assert_eq!(s.profile_name.as_deref(), Some("Bass"));
    assert_eq!(c.dsp_profiles().unwrap().len(), 1);

    let imported = c
        .import_autoeq("Preamp: -3 dB\nFilter 1: ON PK Fc 1000 Hz Gain 2 dB Q 1\n".into())
        .unwrap();
    assert_eq!(imported.report.filters, 1);
    assert!(imported.state.config.parametric.enabled);
    assert!(c.import_autoeq("nope".into()).is_err());

    c.set_playback_speed(1.25, 0.0).unwrap();
    c.shutdown();
    drop(c);

    let c = Core::open_with(data, Box::new(NullOutput::new(48_000))).unwrap();
    let s = c.dsp_state().unwrap();
    assert_eq!(s.output_key, "bt:00:11");
    assert_eq!(s.speed, 1.25);
    assert!(s.config.parametric.enabled);
    assert_eq!(s.config.graphic.gains_db.len(), 31);
    c.shutdown();
}
