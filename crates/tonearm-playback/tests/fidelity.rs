//! End-to-end fidelity: a 16-bit file decoded, resampled to the device rate
//! and rendered by the engine (mix, speed/pitch, DSP chain, output ring)
//! must come out at its own level with THD+N at the 16-bit floor.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_playback::{Engine, EngineConfig, Event, FileOpener, PlayItem, PlayState, Transitions};
use tonearm_testkit::signal;

fn sine_wav(path: &Path, rate: u32, f: f64, secs: f64) {
    let s = signal::sine(rate, secs, f, 0.5, 2);
    let v: Vec<i16> = s.iter().map(|x| (x * 32767.0).round() as i16).collect();
    tonearm_testkit::write_wav_samples(path, rate, 2, &v).unwrap();
}

fn render(path: &Path, device_rate: u32, cfg: EngineConfig) -> Vec<f32> {
    let out = CaptureOutput::new(device_rate, CaptureMode::Exact);
    let rec = out.recording();
    let (e, rx) = Engine::start(Box::new(out), Arc::new(FileOpener), cfg).unwrap();
    e.load(PlayItem::file(1, path), 0, true);
    loop {
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Event::State(PlayState::Stopped)) => break,
            Ok(_) => {}
            Err(e) => panic!("no stop: {e}"),
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    let got = rec.lock().unwrap().clone();
    e.shutdown();
    got
}

#[test]
fn engine_path_is_transparent_at_native_and_resampled_rates() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    sine_wav(&p, 44_100, 997.0, 2.0);
    let quiet = Transitions {
        transport_fade_ms: 0,
        ..Transitions::default()
    };
    // (device rate, speed, pitch, bypass)
    let cases = [
        (44_100, 1.0, 0.0, true),
        (44_100, 1.0, 0.0, false),
        (48_000, 1.0, 0.0, true),
        (48_000, 1.0, 0.0, false),
        (96_000, 1.0, 0.0, false),
    ];
    for (rate, speed, pitch, bypass) in cases {
        let cfg = EngineConfig {
            transitions: quiet,
            speed,
            pitch,
            dsp_bypass: bypass,
            ..EngineConfig::default()
        };
        let got = render(&p, rate, cfg);
        let frames = got.len() / 2;
        let expect = (2.0 * f64::from(rate)) as usize;
        assert!(
            frames.abs_diff(expect) <= 2,
            "{rate} Hz: {frames} frames, expected {expect}"
        );
        let skip = rate as usize / 10;
        let window = &got[..(frames - skip) * 2];
        let (f, amp, _) = signal::fit_sine(window, 2, rate, 997.0, skip);
        let thd = signal::thd_n_db(window, 2, rate, 997.0, skip);
        let case = format!("{rate} Hz bypass={bypass}");
        assert!((f - 997.0).abs() < 0.01, "{case}: {f} Hz");
        assert!((amp - 0.5).abs() < 0.001, "{case}: amplitude {amp}");
        // 16-bit source: ≈ −92 dB; the resampler must not add audible error.
        assert!(thd < -88.0, "{case}: THD+N {thd:.1} dB");
    }
}
