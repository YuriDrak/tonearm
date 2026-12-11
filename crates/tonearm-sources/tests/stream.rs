//! Playback streaming over a slow home link: the read-ahead reader returns
//! the right bytes (with seeks), and audio keeps priority over cover
//! downloads (the first-launch case: no cover cache yet).

use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};
use tonearm_sources::http::{Client, background_slot};
use tonearm_testkit::servers::{HttpFake, Reply};

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8).collect()
}

fn server(audio: &std::path::Path) -> HttpFake {
    let audio = audio.to_owned();
    HttpFake::start(move |_, path, _, _, _| match path {
        "/audio.flac" => Reply::File(audio.clone()),
        _ => Reply::Bytes(bytes(200 * 1024), "image/jpeg"),
    })
}

#[test]
fn read_ahead_reader_returns_the_right_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(1_100_000);
    std::fs::write(&f, &data).unwrap();
    let srv = server(&f);
    let url = format!("{}/audio.flac", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    let mut all = Vec::new();
    r.read_to_end(&mut all).unwrap();
    assert_eq!(all, data);
    // Seeks: back into an old chunk, forward past the prefetched one.
    for at in [700_000u64, 5, 1_000_000, 262_143, 262_144] {
        r.seek(SeekFrom::Start(at)).unwrap();
        let mut b = [0u8; 300];
        let n = r.read(&mut b).unwrap();
        assert!(n > 0);
        assert_eq!(&b[..n], &data[at as usize..at as usize + n], "at {at}");
    }
    // The next chunk was requested before the reader needed it.
    let mut r = Client::default().stream(&url).unwrap();
    let mut b = [0u8; 10];
    r.read_exact(&mut b).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        srv.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|q| q.contains("audio.flac"))
            .count()
            >= 2,
        "read-ahead"
    );
}

/// Time to the first 512 KB of audio while `covers` downloads start first.
fn first_audio(srv: &HttpFake, covers: usize, priority: bool) -> Duration {
    let base = srv.base_url.clone();
    let threads: Vec<_> = (0..covers)
        .map(|i| {
            let url = format!("{base}/cover{i}.jpg");
            std::thread::spawn(move || {
                let _slot = priority.then(|| background_slot(Duration::from_secs(5)));
                let mut r = Client::default().reader(&url).unwrap();
                let mut v = Vec::new();
                r.read_to_end(&mut v).unwrap();
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(50));
    let t = Instant::now();
    let mut r = Client::default()
        .stream(&format!("{base}/audio.flac"))
        .unwrap();
    let mut b = vec![0u8; 512 * 1024];
    r.read_exact(&mut b).unwrap();
    let took = t.elapsed();
    for t in threads {
        t.join().unwrap();
    }
    took
}

#[test]
fn audio_has_priority_over_cover_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    std::fs::write(&f, bytes(1_000_000)).unwrap();
    let srv = server(&f);
    // 400 KB/s: a slow home server (the owner's measured ~250 KB/s).
    srv.set_rate(400 * 1024);
    let without = first_audio(&srv, 8, false);
    let with = first_audio(&srv, 8, true);
    eprintln!("first 512 KB of audio: {without:?} without priority, {with:?} with");
    // 512 KB alone take 1.25 s; at most two covers (1 s) may be ahead of it.
    assert!(with < Duration::from_millis(3_200), "{with:?}");
    assert!(
        with + Duration::from_millis(1_000) < without,
        "{with:?} vs {without:?}"
    );
}
