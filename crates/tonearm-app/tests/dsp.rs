//! DSP facade end to end (A16.1/A16.2): per-output settings that persist
//! across a restart, named profiles, global bypass, AutoEQ import, speed
//! clamping and ReplayGain applied to a scanned library.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tonearm_app::dsp::ProfileStatus;
use tonearm_app::{AppConfig, AppCore, Playback, PlayerOptions};
use tonearm_core::dsp::DspConfig;
use tonearm_core::dsp::config::ReplayGainMode;
use tonearm_core::model::{LibraryFilter, Page, SortOrder, Track, TrackSort};
use tonearm_playback::Transitions;
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_testkit::{Tags, track};

const RATE: u32 = 44_100;

struct Fixture {
    _dir: tempfile::TempDir,
    music: PathBuf,
    data: PathBuf,
}

fn fixture(gains: &[Option<&str>]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for (i, g) in gains.iter().enumerate() {
        let mut tags = Tags::basic(&format!("Song {i}"), "Artist", "Album");
        tags.track = Some(i as u32 + 1);
        tags.rg_track_gain = g.map(str::to_owned);
        track(&music, &format!("album/{:02}.flac", i + 1), 0.5, &tags);
    }
    let data = dir.path().join("data");
    Fixture {
        music,
        data,
        _dir: dir,
    }
}

fn open(f: &Fixture) -> (AppCore, Arc<Mutex<Vec<f32>>>) {
    let out = CaptureOutput::new(RATE, CaptureMode::Exact);
    let rec = out.recording();
    let mut player = PlayerOptions {
        shuffle_seed: Some(1),
        ..PlayerOptions::default()
    };
    player.engine.transitions = Transitions {
        transport_fade_ms: 0,
        ..Transitions::default()
    };
    let core = AppCore::open(
        AppConfig {
            data_dir: f.data.clone(),
            player,
        },
        Box::new(out),
    )
    .unwrap();
    (core, rec)
}

fn scan(core: &AppCore, f: &Fixture) -> Vec<Track> {
    core.add_music_folder(&f.music).unwrap();
    let report = core.scan(false, &Default::default(), &mut |_| {}).unwrap();
    assert_eq!(report.failed, 0, "{report:?}");
    core.library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 100),
        )
        .unwrap()
}

fn wait_until(what: &str, pred: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !pred() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn eq_boost(db: f32) -> DspConfig {
    let mut c = DspConfig::default();
    c.graphic.enabled = true;
    c.graphic.gains_db[3] = db;
    c
}

#[test]
fn per_output_settings_persist_across_restart() {
    let f = fixture(&[]);
    {
        let (core, _) = open(&f);
        let s = core.dsp_state().unwrap();
        assert_eq!(s.output_key, "default");
        assert_eq!(s.config, DspConfig::default());

        core.set_dsp_output("speaker", "Speaker").unwrap();
        core.set_dsp_config(&eq_boost(3.0)).unwrap();
        core.set_dsp_output("bt:AA", "Headphones").unwrap();
        let s = core.set_dsp_config(&eq_boost(-4.0)).unwrap();
        assert_eq!(s.output_label, "Headphones");
        core.set_output_bypass(true).unwrap();

        // Back to the speaker: its own settings, not the headphones'.
        let s = core.set_dsp_output("speaker", "Speaker").unwrap();
        assert_eq!(s.config.graphic.gains_db[3], 3.0);
        assert!(!s.output_bypass);
        core.set_global_bypass(true).unwrap();
        core.set_playback_speed(9.0, -40.0).unwrap();
        core.shutdown();
    }
    let (core, _) = open(&f);
    let s = core.dsp_state().unwrap();
    assert_eq!(s.output_key, "speaker");
    assert_eq!(s.config.graphic.gains_db[3], 3.0);
    assert!(s.global_bypass);
    assert_eq!((s.speed, s.pitch), (3.0, -12.0), "clamped into range");
    let s = core.set_dsp_output("bt:AA", "").unwrap();
    assert_eq!(s.config.graphic.gains_db[3], -4.0);
    assert!(s.output_bypass);
    assert_eq!(
        s.output_label, "Headphones",
        "empty label keeps the old one"
    );
    core.shutdown();
}

/// A slider left a hair off neutral (the owner's 1.0028× / −0.03 st) kept
/// the time-stretch engaged on every track. Values snap to the slider step,
/// including ones stored before snapping existed.
#[test]
fn speed_and_pitch_snap_to_their_steps() {
    let f = fixture(&[]);
    {
        let (core, _) = open(&f);
        let s = core.set_playback_speed(1.0028006, -0.032_247_44).unwrap();
        assert_eq!((s.speed, s.pitch), (1.0, 0.0));
        let s = core.set_playback_speed(1.26, 2.4).unwrap();
        assert_eq!((s.speed, s.pitch), (1.25, 2.5));
        core.shutdown();
    }
    // A value written by an older build is snapped when read back.
    let db = tonearm_library::Database::open(f.data.join("library.db")).unwrap();
    db.set_setting(&tonearm_core::settings::PLAYBACK_SPEED, &1.0028006f32)
        .unwrap();
    db.set_setting(&tonearm_core::settings::PLAYBACK_PITCH, &-0.032_247_44f32)
        .unwrap();
    drop(db);
    let (core, _) = open(&f);
    let s = core.dsp_state().unwrap();
    assert_eq!((s.speed, s.pitch), (1.0, 0.0));
    core.shutdown();
}

#[test]
fn profiles_save_modify_load_and_delete() {
    let f = fixture(&[]);
    let (core, _) = open(&f);
    let s = core.set_dsp_config(&eq_boost(2.0)).unwrap();
    assert_eq!(s.status, ProfileStatus::NotSaved);
    assert!(core.save_dsp_profile().is_err(), "nothing loaded yet");
    assert!(core.save_dsp_profile_as("  ").is_err());

    let s = core.save_dsp_profile_as("Warm").unwrap();
    assert_eq!(s.status, ProfileStatus::Saved);
    assert_eq!(s.profile_name.as_deref(), Some("Warm"));
    let id = s.profile_id.unwrap();

    let s = core.set_dsp_config(&eq_boost(5.0)).unwrap();
    assert_eq!(s.status, ProfileStatus::Modified);
    // Load discards the change.
    let s = core.load_dsp_profile(id).unwrap();
    assert_eq!(s.status, ProfileStatus::Saved);
    assert_eq!(s.config.graphic.gains_db[3], 2.0);

    core.set_dsp_config(&eq_boost(6.0)).unwrap();
    let s = core.save_dsp_profile().unwrap();
    assert_eq!(s.status, ProfileStatus::Saved);

    // Another output loads the same profile.
    core.set_dsp_output("usb:dac", "DAC").unwrap();
    let s = core.load_dsp_profile(id).unwrap();
    assert_eq!(s.config.graphic.gains_db[3], 6.0);

    core.rename_dsp_profile(id, "Bright").unwrap();
    assert_eq!(core.dsp_profiles().unwrap()[0].name, "Bright");
    let s = core.delete_dsp_profile(id).unwrap();
    assert_eq!(s.status, ProfileStatus::NotSaved);
    assert_eq!(s.config.graphic.gains_db[3], 6.0, "settings stay");
    assert!(core.load_dsp_profile(id).is_err());

    let s = core.reset_dsp().unwrap();
    assert_eq!(s.config, DspConfig::default());
    core.shutdown();
}

#[test]
fn autoeq_import() {
    let f = fixture(&[]);
    let (core, _) = open(&f);
    let text = "Preamp: -6.2 dB\n\
                Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70\n\
                Filter 2: ON PK Fc 2000 Hz Gain -3.0 dB Q 1.41\n\
                Filter 3: ON PK Fc 99999 Hz Gain 1 dB Q 1\n";
    let (report, s) = core.import_autoeq(text).unwrap();
    assert_eq!(report.preamp_db, -6.2);
    assert!(report.filters >= 2);
    assert!(
        !report.issues.is_empty(),
        "the out-of-range line is reported"
    );
    assert!(s.config.parametric.enabled);
    assert_eq!(s.config.preamp.gain_db, -6.2);

    let curve = tonearm_app::dsp::eq_curve(&s.config, 64);
    assert_eq!(curve.len(), 64);
    let at = |hz: f32| {
        curve
            .iter()
            .min_by(|a, b| (a.0 - hz).abs().total_cmp(&(b.0 - hz).abs()))
            .unwrap()
            .1
    };
    // The curve includes the -6.2 dB preamp.
    assert!(at(30.0) + 6.2 > 4.0, "low shelf boost");
    assert!(at(2000.0) + 6.2 < -2.0, "peaking cut");

    let err = core.import_autoeq("hello\nworld\n").unwrap_err();
    assert!(err.to_string().contains("not an AutoEQ file"), "{err}");
    // A failed import leaves the settings alone.
    assert_eq!(core.dsp_state().unwrap().config, s.config);
    core.shutdown();
}

fn peak(s: &[f32]) -> f32 {
    s.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}

#[test]
fn replaygain_track_mode_scales_tagged_tracks() {
    let f = fixture(&[None, Some("-6.02 dB")]);
    let (core, rec) = open(&f);
    let tracks = scan(&core, &f);
    let mut cfg = DspConfig::default();
    cfg.replaygain.mode = ReplayGainMode::Track;
    core.set_dsp_config(&cfg).unwrap();

    core.play_tracks(&tracks, 0).unwrap();
    wait_until("playing", || {
        core.player().snapshot().playback == Playback::Playing
    });
    wait_until("stopped", || {
        core.player().snapshot().playback == Playback::Stopped
    });
    let n = (RATE as f64 * 0.5) as usize * 2;
    wait_until("captured", || rec.lock().unwrap().len() >= 2 * n);
    let rec = rec.lock().unwrap();
    // Skip the edges of each track.
    let a = peak(&rec[n / 4..3 * n / 4]);
    let b = peak(&rec[n + n / 4..n + 3 * n / 4]);
    assert!(a > 0.05, "untagged track plays at unity: {a}");
    let ratio = b / a;
    assert!((ratio - 0.5).abs() < 0.02, "-6 dB applied: ratio {ratio}");
    drop(rec);
    core.shutdown();
}
