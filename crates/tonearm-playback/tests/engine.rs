//! Engine integration tests (slice 3 exit criteria, ARCHITECTURE.md §16):
//! sample-exact gapless splice, crossfade shape, start offsets, errors and
//! real-time ("null sink") timing.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_playback::{
    Curve, EndReason, Engine, EngineConfig, Event, FileOpener, PlayItem, PlayState, Transitions,
};
use tonearm_testkit::{Audio, as_f32, write_audio};

const RATE: u32 = 44_100;

fn no_fades() -> Transitions {
    Transitions {
        transport_fade_ms: 0,
        ..Transitions::default()
    }
}

fn start(
    mode: CaptureMode,
    rate: u32,
    tr: Transitions,
) -> (Engine, Receiver<Event>, Arc<Mutex<Vec<f32>>>) {
    let out = CaptureOutput::new(rate, mode);
    let rec = out.recording();
    let cfg = EngineConfig {
        transitions: tr,
        ..EngineConfig::default()
    };
    let (e, rx) = Engine::start(Box::new(out), Arc::new(FileOpener), cfg).expect("engine starts");
    (e, rx, rec)
}

fn fixture(dir: &Path, name: &str, a: &Audio) -> PathBuf {
    let p = dir.join(name);
    write_audio(&p, a).unwrap();
    p
}

/// Collects events until `done` matches one (inclusive) or the timeout expires.
fn until(rx: &Receiver<Event>, timeout: Duration, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let end = Instant::now() + timeout;
    let mut seen = Vec::new();
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(e) => {
                let stop = done(&e);
                seen.push(e);
                if stop {
                    return seen;
                }
            }
            Err(_) => break,
        }
    }
    panic!("timed out; events so far: {seen:?}");
}

/// Waits until the capture holds `frames` frames.
fn wait_recorded(rec: &Mutex<Vec<f32>>, frames: usize) -> Vec<f32> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let len = rec.lock().unwrap().len();
        if len >= frames * 2 || Instant::now() > end {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    rec.lock().unwrap().clone()
}

fn is_stopped(e: &Event) -> bool {
    matches!(e, Event::State(PlayState::Stopped))
}

#[test]
fn gapless_splice_is_sample_exact() {
    let dir = tempfile::tempdir().unwrap();
    // One continuous sine split across two files of odd lengths (not multiples
    // of any block or chunk size), so any dropped or duplicated frame shows.
    let a = Audio::secs(1.0).with_frames(44_101);
    let b = Audio {
        start_frame: a.frames,
        ..Audio::secs(1.0).with_frames(30_007)
    };
    let pa = fixture(dir.path(), "a.flac", &a);
    let pb = fixture(dir.path(), "b.wav", &b);
    let mut want = as_f32(&a.samples());
    want.extend(as_f32(&b.samples()));

    let (e, rx, rec) = start(CaptureMode::Exact, RATE, no_fades());
    e.load(PlayItem::file(1, &pa), 0, true);
    e.set_next(Some(PlayItem::file(2, &pb)));
    let events = until(&rx, Duration::from_secs(10), is_stopped);
    let got = wait_recorded(&rec, want.len() / 2);
    e.shutdown();

    assert_eq!(
        got.len(),
        want.len(),
        "no frame lost or added at the splice"
    );
    assert!(got == want, "splice must be bit-exact");

    let ended: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::TrackEnded {
                key,
                listened_ms,
                reason,
            } => Some((*key, *listened_ms, *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ended,
        vec![
            (1, 1_000, EndReason::Finished),
            (2, 680, EndReason::Finished)
        ]
    );
    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::TrackStarted { key } => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![1, 2]);
    assert!(events.contains(&Event::NeedNext { after: 2 }));
}

#[test]
fn crossfade_overlaps_with_the_configured_curves() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(1.0);
    let b = Audio {
        freq_hz: 660.0,
        ..Audio::secs(1.0)
    };
    let pa = fixture(dir.path(), "a.flac", &a);
    let pb = fixture(dir.path(), "b.flac", &b);
    let (sa, sb) = (as_f32(&a.samples()), as_f32(&b.samples()));
    let fade = 250u32;
    let f = (fade * RATE / 1000) as usize;
    let tr = Transitions {
        crossfade: true,
        fade_in_ms: fade,
        fade_out_ms: fade,
        in_curve: Curve::Linear,
        out_curve: Curve::Linear,
        transport_fade_ms: 0,
        smart: false,
    };

    let (e, rx, rec) = start(CaptureMode::Exact, RATE, tr);
    e.load(PlayItem::file(1, &pa), 0, true);
    e.set_next(Some(PlayItem::file(2, &pb)));
    until(&rx, Duration::from_secs(10), is_stopped);
    let total = sa.len() / 2 + sb.len() / 2 - f;
    let got = wait_recorded(&rec, total);
    e.shutdown();

    assert_eq!(
        got.len() / 2,
        total,
        "tracks overlap by exactly the fade length"
    );
    let la = sa.len() / 2;
    // Before the fade: track A untouched.
    assert_eq!(&got[..(la - f) * 2], &sa[..(la - f) * 2]);
    // During the fade: A × (1 − t) + B × t, both fades ending together.
    for k in 0..f {
        let t = k as f32 / f as f32;
        for c in 0..2 {
            let want = sa[(la - f + k) * 2 + c] * (1.0 - t) + sb[k * 2 + c] * t;
            let have = got[(la - f + k) * 2 + c];
            assert!(
                (want - have).abs() < 1e-5,
                "frame {k} ch {c}: {have} vs {want}"
            );
        }
    }
    // After the fade: track B untouched.
    assert_eq!(&got[la * 2..], &sb[f * 2..]);
}

#[test]
fn crossfade_is_skipped_when_the_next_item_disallows_it() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(0.5);
    let pa = fixture(dir.path(), "a.flac", &a);
    let pb = fixture(dir.path(), "b.flac", &a);
    let tr = Transitions {
        crossfade: true,
        fade_in_ms: 200,
        fade_out_ms: 200,
        transport_fade_ms: 0,
        ..Transitions::default()
    };
    let (e, rx, rec) = start(CaptureMode::Exact, RATE, tr);
    e.load(PlayItem::file(1, &pa), 0, true);
    // Sequential album playback: gapless, no overlap (A03 §6).
    e.set_next(Some(PlayItem {
        allow_crossfade: false,
        ..PlayItem::file(2, &pb)
    }));
    until(&rx, Duration::from_secs(10), is_stopped);
    let got = wait_recorded(&rec, 2 * a.frames as usize);
    e.shutdown();
    assert_eq!(got.len() / 2, 2 * a.frames as usize);
}

#[test]
fn start_offset_and_listened_time() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(2.0);
    let p = fixture(dir.path(), "a.flac", &a);
    let want = as_f32(&a.samples());
    let (e, rx, rec) = start(CaptureMode::Exact, RATE, no_fades());
    e.load(PlayItem::file(7, &p), 1_500, true);
    let events = until(&rx, Duration::from_secs(10), is_stopped);
    let skip = (1_500 * RATE / 1000) as usize;
    let got = wait_recorded(&rec, a.frames as usize - skip);
    e.shutdown();
    assert_eq!(&got[..], &want[skip * 2..]);
    assert!(events.contains(&Event::Duration {
        key: 7,
        duration_ms: Some(2_000)
    }));
    assert!(events.contains(&Event::TrackEnded {
        key: 7,
        listened_ms: 500,
        reason: EndReason::Finished
    }));
}

#[test]
fn engine_resamples_to_the_device_rate() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(1.0);
    let p = fixture(dir.path(), "a.flac", &a);
    let (e, rx, rec) = start(CaptureMode::Exact, 48_000, no_fades());
    assert_eq!(e.sample_rate(), 48_000);
    e.load(PlayItem::file(1, &p), 0, true);
    until(&rx, Duration::from_secs(10), is_stopped);
    let got = wait_recorded(&rec, 48_000);
    e.shutdown();
    assert_eq!(got.len() / 2, 48_000);
}

#[test]
fn unreadable_media_reports_an_error_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.flac");
    std::fs::write(&bad, b"not audio at all").unwrap();
    let (e, rx, _) = start(CaptureMode::Exact, RATE, no_fades());
    e.load(PlayItem::file(3, &bad), 0, true);
    let events = until(&rx, Duration::from_secs(10), is_stopped);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Error { key: 3, .. }))
    );
    assert!(!events.contains(&Event::TrackStarted { key: 3 }));
    assert!(events.contains(&Event::TrackEnded {
        key: 3,
        listened_ms: 0,
        reason: EndReason::Error
    }));
    assert_eq!(e.state(), PlayState::Stopped);

    // A missing file behaves the same; the engine stays usable afterwards.
    e.load(PlayItem::file(4, &dir.path().join("missing.flac")), 0, true);
    let events = until(&rx, Duration::from_secs(10), is_stopped);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Error { key: 4, .. }))
    );
    e.shutdown();
}

/// Null-sink timing: a device-like output pulling on a real-time clock.
#[test]
fn realtime_output_plays_in_real_time_without_underruns() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(1.0);
    let p = fixture(dir.path(), "a.flac", &a);
    let (e, rx, _) = start(
        CaptureMode::Realtime { period: 512 },
        RATE,
        Transitions::default(),
    );
    let t0 = Instant::now();
    e.load(PlayItem::file(1, &p), 0, true);
    until(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TrackStarted { .. })
    });

    // Position advances with the wall clock while playing.
    std::thread::sleep(Duration::from_millis(400));
    let (key, pos) = e.position().expect("playing");
    assert_eq!(key, 1);
    let elapsed = t0.elapsed().as_millis() as u64;
    assert!(
        pos <= elapsed && pos + 250 >= elapsed,
        "position {pos} ms vs elapsed {elapsed} ms"
    );

    until(&rx, Duration::from_secs(5), is_stopped);
    let took = t0.elapsed();
    assert!(
        took >= Duration::from_millis(950) && took < Duration::from_millis(1_600),
        "1 s of audio took {took:?}"
    );
    let stats = e.stats();
    assert_eq!(stats.underruns, 0, "{stats:?}");
    assert!(stats.frames_out >= u64::from(a.frames));
    e.shutdown();
}

#[test]
fn pause_resume_and_seek() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(3.0);
    let p = fixture(dir.path(), "a.flac", &a);
    let (e, rx, rec) = start(
        CaptureMode::Realtime { period: 256 },
        RATE,
        Transitions::default(),
    );
    e.load(PlayItem::file(1, &p), 0, true);
    until(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TrackStarted { .. })
    });
    std::thread::sleep(Duration::from_millis(300));

    e.pause();
    until(&rx, Duration::from_secs(2), |e| {
        matches!(e, Event::State(PlayState::Paused))
    });
    std::thread::sleep(Duration::from_millis(200));
    let (_, paused_at) = e.position().unwrap();
    let len = rec.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(200));
    let (_, still) = e.position().unwrap();
    assert_eq!(paused_at, still, "position frozen while paused");
    // The device keeps pulling silence while paused.
    let tail: Vec<f32> = rec.lock().unwrap()[len..].to_vec();
    assert!(!tail.is_empty() && tail.iter().all(|s| *s == 0.0));

    // Seek while paused, then resume: only the last 500 ms remain.
    e.seek(2_500);
    e.play();
    let t = Instant::now();
    let events = until(&rx, Duration::from_secs(5), is_stopped);
    assert!(
        t.elapsed() < Duration::from_millis(1_000),
        "resumed from the seek point"
    );
    let listened = events.iter().find_map(|e| match e {
        Event::TrackEnded {
            key: 1,
            listened_ms,
            ..
        } => Some(*listened_ms),
        _ => None,
    });
    let listened = listened.expect("track ended");
    assert!(
        (700..=1_000).contains(&listened),
        "listened {listened} ms (seeked-over audio excluded)"
    );
    assert!(
        paused_at >= 250,
        "played ~300 ms before pausing, position {paused_at}"
    );
    e.shutdown();
}

#[test]
fn stop_and_reload_while_playing() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(5.0);
    let pa = fixture(dir.path(), "a.flac", &a);
    let pb = fixture(dir.path(), "b.flac", &Audio::secs(0.3));
    let (e, rx, _) = start(
        CaptureMode::Realtime { period: 256 },
        RATE,
        Transitions::default(),
    );
    e.load(PlayItem::file(1, &pa), 0, true);
    until(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TrackStarted { key: 1 })
    });
    std::thread::sleep(Duration::from_millis(150));

    // Manual skip: the old item ends as Skipped, the new one plays to its end.
    e.load(PlayItem::file(2, &pb), 0, true);
    let events = until(&rx, Duration::from_secs(5), is_stopped);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TrackEnded {
            key: 1,
            reason: EndReason::Skipped,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TrackEnded {
            key: 2,
            reason: EndReason::Finished,
            ..
        }
    )));

    e.load(PlayItem::file(3, &pa), 0, true);
    until(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TrackStarted { key: 3 })
    });
    e.stop();
    let events = until(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TrackEnded { .. })
    });
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TrackEnded {
            key: 3,
            reason: EndReason::Stopped,
            ..
        }
    )));
    assert_eq!(e.state(), PlayState::Stopped);
    assert!(e.position().is_none());
    e.shutdown();
}

/// A stereo WAV whose left channel encodes each frame's index
/// (`k mod 30000`, exact in 16 bits), so a recording tells which source
/// frame was being heard at any moment.
fn index_wav(dir: &Path, rate: u32, secs: f64) -> PathBuf {
    let n = (f64::from(rate) * secs) as usize;
    let mut v = Vec::with_capacity(n * 2);
    for k in 0..n {
        v.push((k % 30_000) as i16);
        v.push(0);
    }
    let p = dir.join("index.wav");
    tonearm_testkit::write_wav_samples(&p, rate, 2, &v).unwrap();
    p
}

/// Bug 2 regression: the reported position must be what is audible (±50 ms)
/// and advance with the wall clock, never faster. The capture plays like a
/// device (fixed periods on a real-time clock, half a period of latency).
#[test]
fn position_is_what_is_audible_and_runs_in_real_time() {
    let rate = 48_000;
    let dir = tempfile::tempdir().unwrap();
    let p = index_wav(dir.path(), rate, 3.0);
    let period = 1024;
    let (e, rx, rec) = start(CaptureMode::Realtime { period }, rate, no_fades());
    e.load(PlayItem::file(1, &p), 0, true);
    until(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TrackStarted { .. })
    });
    let t0 = Instant::now();
    let p0 = e.position().unwrap().1;
    let mut worst_audible = 0f64;
    let mut worst_clock = 0f64;
    let mut prev_k = 0i64;
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(50));
        let (_, pos) = e.position().unwrap();
        let wall = t0.elapsed().as_secs_f64() * 1000.0;
        let r = rec.lock().unwrap();
        let frames = r.len() / 2;
        // The frame being heard now: half a period behind the end of the
        // recording (the capture's simulated device latency).
        let heard = frames.saturating_sub(period / 2);
        let enc = (r[heard * 2] * 32_768.0).round() as i64;
        drop(r);
        // Unwrap the mod-30000 index.
        let mut k = prev_k - prev_k.rem_euclid(30_000) + enc;
        if k < prev_k - 15_000 {
            k += 30_000;
        }
        prev_k = k;
        let audible_ms = k as f64 * 1000.0 / f64::from(rate);
        worst_audible = worst_audible.max((pos as f64 - audible_ms).abs());
        worst_clock = worst_clock.max((pos as f64 - p0 as f64 - wall).abs());
    }
    e.shutdown();
    assert!(
        worst_audible <= 50.0,
        "position vs audible: off by {worst_audible:.1} ms"
    );
    assert!(
        worst_clock <= 50.0,
        "position vs wall clock: off by {worst_clock:.1} ms"
    );
}

/// The same with the engine resampling (44.1 kHz file, 48 kHz device) and
/// speed/pitch engaged: the clock runs at speed × real time.
#[test]
fn position_rate_follows_speed_when_resampling() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(4.0);
    let p = fixture(dir.path(), "a.flac", &a);
    for speed in [1.0f32, 1.5] {
        let out = CaptureOutput::new(48_000, CaptureMode::Realtime { period: 512 });
        let cfg = EngineConfig {
            transitions: no_fades(),
            speed,
            ..EngineConfig::default()
        };
        let (e, rx) = Engine::start(Box::new(out), Arc::new(FileOpener), cfg).unwrap();
        e.load(PlayItem::file(1, &p), 0, true);
        until(&rx, Duration::from_secs(5), |e| {
            matches!(e, Event::TrackStarted { .. })
        });
        std::thread::sleep(Duration::from_millis(200));
        let (t0, p0) = (Instant::now(), e.position().unwrap().1);
        std::thread::sleep(Duration::from_millis(1500));
        let (t1, p1) = (Instant::now(), e.position().unwrap().1);
        e.shutdown();
        let rate = (p1 - p0) as f64 / (t1 - t0).as_millis() as f64;
        assert!(
            (rate - f64::from(speed)).abs() < 0.04,
            "speed {speed}: position advanced at {rate:.3}× real time"
        );
    }
}

/// Android bug 1 ("play snaps back"): when the queue ends, the render thread
/// queues its `Idle` note until the last frames are audible. A load issued
/// in that window (play pressed, a skip, the next item arriving late) must
/// not be wiped by that stale note.
#[test]
fn a_load_right_at_the_end_of_the_queue_keeps_playing() {
    let dir = tempfile::tempdir().unwrap();
    let short = fixture(dir.path(), "short.flac", &Audio::secs(0.4));
    let long = fixture(dir.path(), "long.flac", &Audio::secs(5.0));
    for (i, delay) in [300u64, 340, 380, 420, 460].into_iter().enumerate() {
        let (e, rx, rec) = start(CaptureMode::Realtime { period: 512 }, RATE, no_fades());
        e.load(PlayItem::file(1, &short), 0, true);
        until(&rx, Duration::from_secs(5), |e| {
            matches!(e, Event::TrackStarted { key: 1 })
        });
        std::thread::sleep(Duration::from_millis(delay));
        e.load(PlayItem::file(2, &long), 0, true);
        until(&rx, Duration::from_secs(5), |e| {
            matches!(e, Event::TrackStarted { key: 2 })
        });
        std::thread::sleep(Duration::from_millis(600));
        let late: Vec<Event> = rx.try_iter().collect();
        assert_eq!(
            e.state(),
            PlayState::Playing,
            "run {i} ({delay} ms): {late:?}"
        );
        assert!(
            !late.iter().any(is_stopped),
            "run {i} ({delay} ms): stopped after the new load: {late:?}"
        );
        let r = rec.lock().unwrap();
        let tail = &r[r.len().saturating_sub(4096)..];
        assert!(
            tail.iter().any(|s| s.abs() > 0.01),
            "run {i} ({delay} ms): silent after the new load"
        );
        drop(r);
        e.shutdown();
    }
}

/// Skipping to the item that is already prepared as the next one (the
/// player prepares it after each start, then the user presses next): the
/// worker has it open, so the load reuses the decoder in place. It must
/// start, from its beginning.
#[test]
fn loading_the_prepared_next_item_starts_it() {
    let dir = tempfile::tempdir().unwrap();
    let a = fixture(dir.path(), "a.flac", &Audio::secs(5.0));
    let b = fixture(dir.path(), "b.flac", &Audio::secs(5.0));
    for round in 0..10u64 {
        let (e, rx, _) = start(CaptureMode::Realtime { period: 256 }, RATE, no_fades());
        e.load(PlayItem::file(1, &a), 0, true);
        until(&rx, Duration::from_secs(5), |e| {
            matches!(e, Event::TrackStarted { key: 1 })
        });
        e.set_next(Some(PlayItem::file(2, &b)));
        std::thread::sleep(Duration::from_millis(round * 20));
        e.load(PlayItem::file(3, &b), 0, true);
        until(&rx, Duration::from_secs(5), |e| {
            matches!(e, Event::TrackStarted { key: 3 })
        });
        std::thread::sleep(Duration::from_millis(300));
        let (key, pos) = e.position().unwrap();
        assert_eq!(key, 3, "round {round}");
        assert!((200..800).contains(&pos), "round {round}: at {pos} ms");
        e.shutdown();
    }
}

/// Two quick skips: the first item's start is heard only after the second
/// load (notes wait for the device), so its slot is no longer current. The
/// note is stale: reporting it would move the player back to the skipped
/// item and prepare the wrong next one.
#[test]
fn a_start_heard_after_a_newer_load_is_not_reported() {
    let dir = tempfile::tempdir().unwrap();
    let a = fixture(dir.path(), "a.flac", &Audio::secs(5.0));
    let b = fixture(dir.path(), "b.flac", &Audio::secs(5.0));
    for round in 0..10u64 {
        let (e, rx, _) = start(
            CaptureMode::Realtime { period: 256 },
            RATE,
            Transitions::default(),
        );
        e.load(PlayItem::file(1, &a), 0, true);
        until(&rx, Duration::from_secs(5), |e| {
            matches!(e, Event::TrackStarted { key: 1 })
        });
        e.load(PlayItem::file(2, &b), 0, true);
        std::thread::sleep(Duration::from_millis(5 + round * 3));
        e.load(PlayItem::file(3, &a), 0, true);
        let mut started = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(1500);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(Event::TrackStarted { key }) => started.push(key),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert_eq!(started, vec![3], "round {round}");
        e.shutdown();
    }
}
