//! Time to first audio (load → first frames handed to a real-time device),
//! the "very important A" targets: local < 150 ms, FLAC on a LAN < 1 s.
//! The LAN case streams from the fake server at 4 MB/s (the owner's
//! Navidrome measured 3.0–3.6 MB/s on the LAN).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::sources::AppOpener;
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_playback::{Engine, EngineConfig, Event, FileOpener, MediaOpener, PlayItem};
use tonearm_testkit::servers::{HttpFake, Reply};
use tonearm_testkit::{Audio, write_audio, write_flac};

fn first_audio(opener: Arc<dyn MediaOpener>, locator: &str, ext: &str) -> Duration {
    let out = CaptureOutput::new(48_000, CaptureMode::Realtime { period: 512 });
    let (e, rx) = Engine::start(Box::new(out), opener, EngineConfig::default()).unwrap();
    let t = Instant::now();
    e.load(
        PlayItem {
            key: 1,
            locator: locator.to_owned(),
            extension: Some(ext.into()),
            allow_crossfade: false,
            gain_mb: 0,
        },
        0,
        true,
    );
    let took = loop {
        if e.stats().frames_out > 0 {
            break t.elapsed();
        }
        if let Ok(Event::Error { message, .. }) = rx.try_recv() {
            panic!("{message}");
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no audio");
        std::thread::sleep(Duration::from_millis(1));
    };
    e.shutdown();
    took
}

fn fixtures(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    // A 3-minute track: the old reader's floor was a whole first chunk.
    let a = Audio::secs(180.0);
    let flac = dir.join("a.flac");
    write_flac(&flac, &a).unwrap();
    let wav = dir.join("a.wav");
    write_audio(&wav, &a).unwrap();
    (flac, wav)
}

#[test]
fn local_files_start_within_150_ms() {
    let dir = tempfile::tempdir().unwrap();
    let (flac, wav) = fixtures(dir.path());
    for (p, ext) in [(&flac, "flac"), (&wav, "wav")] {
        let took = first_audio(Arc::new(FileOpener), p.to_str().unwrap(), ext);
        eprintln!("local {ext}: {took:?}");
        assert!(took < Duration::from_millis(150), "local {ext}: {took:?}");
    }
}

#[test]
fn lan_streams_start_within_targets() {
    let dir = tempfile::tempdir().unwrap();
    let (flac, wav) = fixtures(dir.path());
    let root = dir.path().to_owned();
    // Concurrent, like Navidrome: the tail prefetch runs beside the body.
    let srv = HttpFake::start_concurrent(move |_, path, _, _, _| {
        Reply::File(root.join(path.trim_start_matches('/')))
    });
    srv.set_rate(4 * 1024 * 1024);
    let _ = (&flac, &wav);
    for (name, budget) in [("a.flac", 1_000), ("a.wav", 500)] {
        let url = format!("{}/{name}", srv.base_url);
        let ext = name.rsplit('.').next().unwrap();
        let took = first_audio(Arc::new(AppOpener::default()), &url, ext);
        eprintln!("LAN {name}: {took:?}");
        assert!(took < Duration::from_millis(budget), "LAN {name}: {took:?}");
    }
}
