//! Processing profiles and per-output settings (schema v5).

use tonearm_core::dsp::DspConfig;
use tonearm_library::{Database, OutputDsp};

#[test]
fn profiles_save_load_rename_delete() {
    let db = Database::open_in_memory().unwrap();
    let mut c = DspConfig::default();
    c.graphic.enabled = true;
    c.graphic.gains_db[0] = 4.0;
    let id = db.save_dsp_profile("Headphones", &c).unwrap();
    // Same name (any case) overwrites.
    c.graphic.gains_db[0] = 5.0;
    assert_eq!(db.save_dsp_profile("headphones", &c).unwrap(), id);
    let p = db.dsp_profile(id).unwrap().unwrap();
    assert_eq!(p.config.graphic.gains_db[0], 5.0);
    c.boost_mb = 200.0;
    assert!(db.update_dsp_profile(id, &c).unwrap());
    db.rename_dsp_profile(id, "Studio").unwrap();
    let all = db.dsp_profiles().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].name.as_str(), all[0].config.boost_mb),
        ("Studio", 200.0)
    );

    db.set_output_dsp(&OutputDsp {
        output_key: "bt:WH-1000".into(),
        label: "WH-1000".into(),
        config: c.clone(),
        profile_id: Some(id),
        bypass: false,
    })
    .unwrap();
    db.delete_dsp_profile(id).unwrap();
    let o = db.output_dsp("bt:WH-1000").unwrap().unwrap();
    assert_eq!(o.profile_id, None);
    assert_eq!(o.config, c.clamped());
}

#[test]
fn outputs_are_independent_and_out_of_range_values_are_clamped() {
    let db = Database::open_in_memory().unwrap();
    let mut loud = DspConfig::default();
    loud.preamp.gain_db = 50.0;
    for (k, bypass) in [("speaker", true), ("wired", false)] {
        db.set_output_dsp(&OutputDsp {
            output_key: k.into(),
            label: k.into(),
            config: loud.clone(),
            profile_id: None,
            bypass,
        })
        .unwrap();
    }
    let s = db.output_dsp("speaker").unwrap().unwrap();
    assert!(s.bypass);
    assert_eq!(s.config.preamp.gain_db, 12.0);
    assert!(!db.output_dsp("wired").unwrap().unwrap().bypass);
    assert!(db.output_dsp("usb").unwrap().is_none());
    assert_eq!(db.output_dsps().unwrap().len(), 2);
}
