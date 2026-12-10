//! Engine + processing integration (A16): profile and ReplayGain gains,
//! gapless profile switching, speed, skip silence, fade-out before a skip,
//! smart fades.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_playback::tonearm_dsp::DspConfig;
use tonearm_playback::{
    Curve, Engine, EngineConfig, Event, FileOpener, PlayItem, PlayState, Transitions,
};
use tonearm_testkit::{Audio, as_f32, write_audio, write_wav_samples};

const RATE: u32 = 44_100;

fn quiet() -> Transitions {
    Transitions {
        transport_fade_ms: 0,
        ..Transitions::default()
    }
}

fn start(mode: CaptureMode, cfg: EngineConfig) -> (Engine, Receiver<Event>, Arc<Mutex<Vec<f32>>>) {
    let out = CaptureOutput::new(RATE, mode);
    let rec = out.recording();
    let (e, rx) = Engine::start(Box::new(out), Arc::new(FileOpener), cfg).expect("engine starts");
    (e, rx, rec)
}

fn fixture(dir: &Path, name: &str, a: &Audio) -> PathBuf {
    let p = dir.join(name);
    write_audio(&p, a).unwrap();
    p
}

/// Tone and silence segments (seconds), 440 Hz at −12 dBFS, stereo.
fn segments(dir: &Path, name: &str, parts: &[(bool, f64)]) -> PathBuf {
    let mut v = Vec::new();
    let mut n = 0u64;
    for &(tone, secs) in parts {
        for _ in 0..(secs * f64::from(RATE)) as usize {
            let s = if tone {
                (0.25
                    * 32767.0
                    * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / f64::from(RATE)).sin())
                    as i16
            } else {
                0
            };
            v.extend([s, s]);
            n += 1;
        }
    }
    let p = dir.join(name);
    write_wav_samples(&p, RATE, 2, &v).unwrap();
    p
}

fn wait_stopped(rx: &Receiver<Event>, timeout: Duration) {
    let end = Instant::now() + timeout;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if let Ok(Event::State(PlayState::Stopped)) = rx.recv_timeout(left) {
            return;
        }
    }
    panic!("did not stop");
}

/// The recording once it stops growing (exact capture) or after 300 ms
/// (real-time capture keeps padding silence).
fn settle(rec: &Mutex<Vec<f32>>) -> Vec<f32> {
    let mut last = 0;
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(100));
        let len = rec.lock().unwrap().len();
        if len == last {
            break;
        }
        last = len;
    }
    rec.lock().unwrap().clone()
}

#[test]
fn profile_preamp_and_replaygain_scale_the_output() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(0.5);
    let p = fixture(dir.path(), "a.flac", &a);
    let want = as_f32(&a.samples());
    let mut dsp = DspConfig::default();
    dsp.preamp.gain_db = -6.0;
    let cfg = EngineConfig {
        transitions: quiet(),
        dsp,
        ..EngineConfig::default()
    };
    let (e, rx, rec) = start(CaptureMode::Exact, cfg);
    e.load(
        PlayItem {
            gain_mb: -300,
            ..PlayItem::file(1, &p)
        },
        0,
        true,
    );
    wait_stopped(&rx, Duration::from_secs(10));
    let got = settle(&rec);
    e.shutdown();
    assert_eq!(got.len(), want.len());
    let g = 10f32.powf(-9.0 / 20.0);
    for (x, y) in got.iter().zip(&want) {
        assert!((x - y * g).abs() < 1e-5);
    }
}

#[test]
fn switching_profiles_mid_track_keeps_every_frame() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(2.0);
    let p = fixture(dir.path(), "a.flac", &a);
    let (e, rx, rec) = start(
        CaptureMode::Realtime { period: 256 },
        EngineConfig {
            transitions: quiet(),
            ..EngineConfig::default()
        },
    );
    e.load(PlayItem::file(1, &p), 0, true);
    let mut busy = DspConfig::default();
    busy.graphic.enabled = true;
    busy.graphic.gains_db[5] = 6.0;
    busy.spatial.crossfeed.enabled = true;
    for i in 0..12 {
        std::thread::sleep(Duration::from_millis(100));
        e.set_dsp(&busy, i % 2 == 1);
    }
    wait_stopped(&rx, Duration::from_secs(10));
    let got = settle(&rec);
    e.shutdown();
    // Realtime capture pads with silence only on underruns; count non-silent frames.
    let audible = got
        .chunks(2)
        .skip_while(|f| f[0] == 0.0)
        .take(a.frames as usize)
        .filter(|f| f[0].abs() > 0.0)
        .count();
    assert!(audible as f64 > f64::from(a.frames) * 0.99, "{audible}");
    assert_eq!(e_underruns(&got), 0);
}

/// Silent gaps of more than 5 ms inside the audible region.
fn e_underruns(got: &[f32]) -> usize {
    let x: Vec<f32> = got.chunks(2).map(|f| f[0]).collect();
    let first = x.iter().position(|v| v.abs() > 0.01).unwrap_or(0);
    let last = x.iter().rposition(|v| v.abs() > 0.01).unwrap_or(0);
    let mut run = 0;
    let mut gaps = 0;
    for v in &x[first..last] {
        if v.abs() < 1e-4 {
            run += 1;
            if run == 220 {
                gaps += 1;
            }
        } else {
            run = 0;
        }
    }
    gaps
}

#[test]
fn double_speed_halves_the_duration() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(3.0);
    let p = fixture(dir.path(), "a.flac", &a);
    let cfg = EngineConfig {
        transitions: quiet(),
        speed: 2.0,
        ..EngineConfig::default()
    };
    let (e, rx, rec) = start(CaptureMode::Exact, cfg);
    e.load(PlayItem::file(1, &p), 0, true);
    wait_stopped(&rx, Duration::from_secs(10));
    let got = settle(&rec);
    e.shutdown();
    let ratio = (got.len() / 2) as f64 / (f64::from(a.frames) / 2.0);
    assert!((ratio - 1.0).abs() < 0.03, "ratio {ratio}");
}

#[test]
fn skip_silence_shortens_long_gaps_only() {
    let dir = tempfile::tempdir().unwrap();
    let p = segments(
        dir.path(),
        "g.wav",
        &[
            (true, 1.0),
            (false, 3.0),
            (true, 1.0),
            (false, 0.2),
            (true, 0.5),
        ],
    );
    let cfg = EngineConfig {
        transitions: quiet(),
        skip_silence: true,
        ..EngineConfig::default()
    };
    let (e, rx, rec) = start(CaptureMode::Exact, cfg);
    e.load(PlayItem::file(1, &p), 0, true);
    wait_stopped(&rx, Duration::from_secs(10));
    let got = settle(&rec);
    e.shutdown();
    let secs = (got.len() / 2) as f64 / f64::from(RATE);
    // 2.5 s of tone + 0.2 s short gap kept + ≈0.42 s of the long gap.
    assert!((secs - 3.12).abs() < 0.05, "{secs}");
}

/// Max |second difference| of channel 0.
fn roughness(x: &[f32]) -> f32 {
    let v: Vec<f32> = x.chunks(2).map(|f| f[0]).collect();
    v.windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn manual_skip_fades_out_before_switching() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(4.0);
    let b = Audio {
        freq_hz: 330.0,
        ..Audio::secs(0.5)
    };
    let pa = fixture(dir.path(), "a.flac", &a);
    let pb = fixture(dir.path(), "b.flac", &b);
    let cfg = EngineConfig {
        transitions: Transitions {
            transport_fade_ms: 20,
            ..Transitions::default()
        },
        ..EngineConfig::default()
    };
    let (e, rx, rec) = start(CaptureMode::Realtime { period: 256 }, cfg);
    e.load(PlayItem::file(1, &pa), 0, true);
    std::thread::sleep(Duration::from_millis(437));
    e.load(PlayItem::file(2, &pb), 0, true);
    wait_stopped(&rx, Duration::from_secs(10));
    let got = settle(&rec);
    e.shutdown();
    // A 440 Hz sine at 0.25 has |Δ²| ≤ 0.001; a hard cut would jump up to ~0.5.
    // (B's own end, a file edge, is excluded.)
    let last = got.chunks(2).rposition(|f| f[0].abs() > 0.02).unwrap();
    let r = roughness(&got[..last * 2]);
    assert!(r < 0.01, "roughness {r}");
}

#[test]
fn smart_fades_skip_quiet_tail_and_lead_in() {
    let dir = tempfile::tempdir().unwrap();
    let pa = segments(dir.path(), "a.wav", &[(true, 1.0), (false, 2.5)]);
    let pb = segments(dir.path(), "b.wav", &[(false, 0.8), (true, 1.0)]);
    let tr = Transitions {
        crossfade: true,
        fade_in_ms: 300,
        fade_out_ms: 300,
        in_curve: Curve::Linear,
        out_curve: Curve::Linear,
        transport_fade_ms: 0,
        smart: true,
    };
    let (e, rx, rec) = start(
        CaptureMode::Realtime { period: 256 },
        EngineConfig {
            transitions: tr,
            ..EngineConfig::default()
        },
    );
    e.load(PlayItem::file(1, &pa), 0, true);
    e.set_next(Some(PlayItem::file(2, &pb)));
    wait_stopped(&rx, Duration::from_secs(15));
    let got = settle(&rec);
    e.shutdown();
    let x: Vec<f32> = got.chunks(2).map(|f| f[0]).collect();
    let first = x.iter().position(|v| v.abs() > 0.01).unwrap();
    let last = x.iter().rposition(|v| v.abs() > 0.01).unwrap();
    // Longest quiet stretch between the two tones.
    let (mut run, mut longest) = (0usize, 0usize);
    for v in &x[first..last] {
        if v.abs() < 0.003 {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let gap = longest as f64 / f64::from(RATE);
    assert!(
        gap < 0.15,
        "quiet gap {gap:.2} s (fixed fades would leave ~3 s)"
    );
    let audible = (last - first) as f64 / f64::from(RATE);
    assert!(audible < 2.3, "{audible}");
}
