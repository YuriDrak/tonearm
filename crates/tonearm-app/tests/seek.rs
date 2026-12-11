//! Seek acceptance (owner's bug B: dragging back and forth sometimes did
//! not resume at the chosen point, or froze the audio).
//!
//! 200 random seeks in about 10 s, through the engine on a device-like
//! real-time output, from a local file and from the fake HTTP server (range
//! requests, a cancelled request per far seek). The file's samples encode
//! their own frame index, so the recording says exactly which source frame
//! is audible. After the burst, audio must resume at the last target within
//! ±50 ms, within the latency budget, and keep playing in real time.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tonearm_app::sources::AppOpener;
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_playback::{
    Engine, EngineConfig, Event, FileOpener, MediaOpener, PlayItem, Transitions,
};
use tonearm_testkit::servers::{HttpFake, Reply};

const RATE: u32 = 48_000;
const PERIOD: usize = 512;
const SECS: f64 = 40.0;

/// Left = k mod 30000, right = k / 30000: exact in 16 bits up to 30000².
fn index_wav(dir: &Path) -> PathBuf {
    let n = (f64::from(RATE) * SECS) as usize;
    let mut v = Vec::with_capacity(n * 2);
    for k in 0..n {
        v.push((k % 30_000) as i16);
        v.push((k / 30_000) as i16);
    }
    let p = dir.join("index.wav");
    tonearm_testkit::write_wav_samples(&p, RATE, 2, &v).unwrap();
    p
}

/// Source frame audible now: half a period behind the end of the recording
/// (the capture's device latency). `None` while silent.
fn heard(rec: &Mutex<Vec<f32>>) -> Option<u64> {
    let r = rec.lock().unwrap();
    let frames = r.len() / 2;
    let i = frames.checked_sub(PERIOD / 2 + 1)?;
    let (l, h) = (r[i * 2], r[i * 2 + 1]);
    let (l, h) = ((l * 32_768.0).round(), (h * 32_768.0).round());
    if l == 0.0 && h == 0.0 {
        return None; // silence (or frame 0)
    }
    Some(h as u64 * 30_000 + l as u64)
}

fn ms(frames: u64) -> f64 {
    frames as f64 * 1000.0 / f64::from(RATE)
}

struct Outcome {
    latency: Duration,
}

fn stress(opener: Arc<dyn MediaOpener>, locator: &str, budget: Duration) -> Outcome {
    let out = CaptureOutput::new(RATE, CaptureMode::Realtime { period: PERIOD });
    let rec = out.recording();
    let cfg = EngineConfig {
        // No transport fades: the first frame after a seek decodes exactly.
        transitions: Transitions {
            transport_fade_ms: 0,
            ..Transitions::default()
        },
        ..EngineConfig::default()
    };
    let (e, rx) = Engine::start(Box::new(out), opener, cfg).unwrap();
    let item = PlayItem {
        key: 1,
        locator: locator.to_owned(),
        extension: Some("wav".into()),
        allow_crossfade: false,
        gain_mb: 0,
    };
    e.load(item, 0, true);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Event::TrackStarted { .. }) => break,
            Ok(Event::Error { message, .. }) => panic!("{message}"),
            Ok(_) => {}
            Err(_) => panic!("never started"),
        }
    }

    // The burst: 200 seeks, 0–100 ms apart (≈10 s).
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = |m: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % m
    };
    let max_ms = (SECS * 1000.0) as u64 - 8_000;
    let mut target = 0;
    for _ in 0..200 {
        target = rnd(max_ms);
        e.seek(target);
        std::thread::sleep(Duration::from_millis(rnd(100)));
    }
    let t_seek = Instant::now();
    let want = target * u64::from(RATE) / 1000;

    // Audio resumes at the target.
    let latency = loop {
        if let Some(k) = heard(&rec)
            && (ms(k) - target as f64).abs() < 50.0
        {
            break t_seek.elapsed();
        }
        assert!(
            t_seek.elapsed() < Duration::from_secs(5),
            "audio never resumed at {target} ms; hearing {:?} ms",
            heard(&rec).map(ms)
        );
        std::thread::sleep(Duration::from_millis(2));
    };

    // Then plays on in real time, and the reported position is what is heard.
    std::thread::sleep(Duration::from_millis(1_000));
    let k = heard(&rec).expect("still playing after the burst");
    let elapsed = t_seek.elapsed().as_secs_f64() * 1000.0;
    let advanced = ms(k) - ms(want);
    assert!(
        advanced > 0.0 && (advanced - (elapsed - latency.as_secs_f64() * 1000.0)).abs() < 60.0,
        "after the burst: advanced {advanced:.0} ms in {elapsed:.0} ms (latency {latency:?})"
    );
    let (_, pos) = e.position().unwrap();
    assert!(
        (pos as f64 - ms(heard(&rec).unwrap())).abs() <= 50.0,
        "position {pos} ms vs audible {:.0} ms",
        ms(heard(&rec).unwrap())
    );
    let stats = e.stats();
    e.shutdown();
    assert!(
        latency <= budget,
        "seek latency {latency:?} over {budget:?} ({stats:?})"
    );
    Outcome { latency }
}

#[test]
fn two_hundred_random_seeks_on_a_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let p = index_wav(dir.path());
    let o = stress(
        Arc::new(FileOpener),
        p.to_str().unwrap(),
        Duration::from_millis(150),
    );
    eprintln!("local: last seek audible after {:?}", o.latency);
}

#[test]
fn two_hundred_random_seeks_on_an_http_stream() {
    let dir = tempfile::tempdir().unwrap();
    let p = index_wav(dir.path());
    let file = p.clone();
    let srv = HttpFake::start(move |_, _, _, _, _| Reply::File(file.clone()));
    // A LAN-ish link: 4 MB/s (the WAV is 7.7 MB; seeks land far outside
    // what has been downloaded).
    srv.set_rate(4 * 1024 * 1024);
    let url = format!("{}/index.wav", srv.base_url);
    let o = stress(
        Arc::new(AppOpener::default()),
        &url,
        Duration::from_millis(500),
    );
    eprintln!("http: last seek audible after {:?}", o.latency);
}
