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

/// Progressive streaming: the first bytes are readable as soon as they
/// arrive, not after a whole 256 KB chunk (the old reader's floor on the
/// time to first audio: ~1 s at the owner's ~250 KB/s).
#[test]
fn first_bytes_are_readable_before_a_chunk_completes() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(1_000_000);
    std::fs::write(&f, &data).unwrap();
    let srv = server(&f);
    srv.set_rate(200 * 1024);
    let url = format!("{}/audio.flac", srv.base_url);
    let first = |chunked: bool| {
        let t = Instant::now();
        let mut b = [0u8; 16 * 1024];
        if chunked {
            let mut r = Client::default().chunked_stream(&url).unwrap();
            r.read_exact(&mut b).unwrap();
        } else {
            let mut r = Client::default().stream(&url).unwrap();
            r.read_exact(&mut b).unwrap();
            assert_eq!(&b[..], &data[..b.len()]);
        }
        t.elapsed()
    };
    let progressive = first(false);
    // Let the server finish the old reader's in-flight body first.
    std::thread::sleep(Duration::from_millis(200));
    let chunked = first(true);
    eprintln!("first 16 KB: progressive {progressive:?}, chunked {chunked:?}");
    assert!(progressive < Duration::from_millis(400), "{progressive:?}");
    assert!(chunked > Duration::from_millis(1_000), "{chunked:?}");
}

/// A seek far ahead starts a new range request at that offset at once
/// (rather than waiting for the sequential download to get there).
#[test]
fn far_seeks_restart_the_download_at_the_offset() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(3_000_000);
    std::fs::write(&f, &data).unwrap();
    let srv = server(&f);
    srv.set_rate(300 * 1024);
    let url = format!("{}/audio.flac", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    assert_eq!(r.len(), Some(3_000_000));
    let mut b = [0u8; 4096];
    r.read_exact(&mut b).unwrap();
    for at in [2_500_000u64, 900_000, 10, 2_999_000, 1_500_000] {
        let t = Instant::now();
        r.seek(SeekFrom::Start(at)).unwrap();
        let n = r.read(&mut b).unwrap();
        assert!(n > 0);
        assert_eq!(&b[..n], &data[at as usize..at as usize + n], "at {at}");
        // Sequential download to 2.5 MB would take 8 s at this rate.
        assert!(
            t.elapsed() < Duration::from_millis(1_500),
            "at {at}: {:?}",
            t.elapsed()
        );
    }
    // Reading on from a seek is contiguous across the download's pieces.
    r.seek(SeekFrom::Start(1_000_001)).unwrap();
    let mut v = vec![0u8; 200_000];
    r.read_exact(&mut v).unwrap();
    assert_eq!(v, data[1_000_001..1_200_001]);
}

/// Without range support (and here without a length either: a chunked
/// body, like a transcoded stream) the body is read sequentially; seeks
/// still work (back: a new body skipped forward) and the content is right.
#[test]
fn servers_without_ranges_still_play_and_seek() {
    let data = bytes(700_000);
    let body = data.clone();
    let srv = HttpFake::start(move |_, _, _, _, _| Reply::Bytes(body.clone(), "audio/mpeg"));
    let url = format!("{}/stream.mp3", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    let mut all = Vec::new();
    r.read_to_end(&mut all).unwrap();
    assert_eq!(all, data);
    for at in [600_000u64, 100, 300_000] {
        r.seek(SeekFrom::Start(at)).unwrap();
        let mut b = [0u8; 1000];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data[at as usize..at as usize + 1000], "at {at}");
    }
}

/// 200 random seeks with small reads on a slow link: every read returns the
/// right bytes and the whole burst finishes (no deadlock waiting for bytes a
/// cancelled request will never deliver).
#[test]
fn a_burst_of_seeks_never_deadlocks() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(4_000_000);
    std::fs::write(&f, &data).unwrap();
    let srv = server(&f);
    srv.set_rate(2 * 1024 * 1024);
    let url = format!("{}/audio.flac", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    let mut x = 12345u64;
    let t = Instant::now();
    for i in 0..200 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let at = x % 3_990_000;
        r.seek(SeekFrom::Start(at)).unwrap();
        // Most seeks are abandoned at once (a drag); some read a little.
        if i % 4 == 0 {
            let mut b = [0u8; 2048];
            r.read_exact(&mut b).unwrap();
            assert_eq!(
                &b[..],
                &data[at as usize..at as usize + 2048],
                "seek {i} at {at}"
            );
        }
    }
    assert!(t.elapsed() < Duration::from_secs(30), "{:?}", t.elapsed());
}

/// A read near the end (a tag probe: ID3v1/APE, 160 bytes before the end
/// on the owner's FLACs) is served from the tail, fetched alongside the
/// download once the length is known: the download from the start keeps
/// going and reading on needs no new request. It used to cancel the
/// download, and the decoder's next read reopened it.
#[test]
fn tag_reads_at_the_end_keep_the_download() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(2_000_000);
    std::fs::write(&f, &data).unwrap();
    let audio = f.clone();
    let srv = HttpFake::start_concurrent(move |_, _, _, _, _| Reply::File(audio.clone()));
    srv.set_rate(1024 * 1024);
    let url = format!("{}/audio.flac", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    let mut b = vec![0u8; 4096];
    r.read_exact(&mut b).unwrap();
    // Half of the file has arrived.
    std::thread::sleep(Duration::from_millis(1_000));
    r.seek(SeekFrom::End(-160)).unwrap();
    let mut tag = [0u8; 128];
    r.read_exact(&mut tag).unwrap();
    assert_eq!(&tag[..], &data[2_000_000 - 160..2_000_000 - 32]);
    r.seek(SeekFrom::Start(4096)).unwrap();
    let mut v = vec![0u8; 500_000];
    r.read_exact(&mut v).unwrap();
    assert_eq!(v, data[4096..504_096]);
    let ranges: Vec<String> = srv
        .peers
        .lock()
        .unwrap()
        .iter()
        .map(|(_, r)| r.clone().unwrap_or_default())
        .collect();
    assert_eq!(
        ranges,
        [
            "bytes=0-".to_owned(),
            format!("bytes={}-1999999", 2_000_000 - 16 * 1024)
        ],
        "the download was restarted"
    );
}

/// A decoder seek that bisects (FLAC without a seek table) reads a little at
/// many far offsets. Each probe is a bounded request whose connection is
/// reused by the next: through a tunnel a new TLS connection per probe cost
/// 0.3-0.5 s, and a resume at 111 s took 5 s on the owner's phone.
#[test]
fn bisecting_seeks_reuse_one_connection() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(10_000_000);
    std::fs::write(&f, &data).unwrap();
    let srv = server(&f);
    srv.set_rate(2 * 1024 * 1024);
    let url = format!("{}/audio.flac", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    let mut b = vec![0u8; 4096];
    r.read_exact(&mut b).unwrap();
    // Bisection towards 4 MB, as symphonia's FLAC reader does.
    let (mut lo, mut hi) = (0u64, 9_900_000u64);
    for _ in 0..10 {
        let mid = (lo + hi) / 2;
        r.seek(SeekFrom::Start(mid)).unwrap();
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data[mid as usize..mid as usize + 4096]);
        if mid < 4_000_000 { lo = mid } else { hi = mid }
    }
    let peers = srv.peers.lock().unwrap().clone();
    // Without the first request and the tail prefetch.
    let tail = format!("bytes={}-9999999", 10_000_000 - 16 * 1024);
    let probes: Vec<_> = peers[1..]
        .iter()
        .filter(|(_, r)| r.as_deref() != Some(tail.as_str()))
        .cloned()
        .collect();
    // Bounded, except where the decoder read on past a window (an
    // open-ended continuation).
    let open = probes
        .iter()
        .filter(|(_, r)| r.as_deref().is_some_and(|r| r.ends_with('-')));
    assert!(open.count() <= 1, "probes must be bounded: {probes:?}");
    // Connections over the whole run: the first (cut by the first seek), the
    // tail prefetch's (pooled afterwards) and at most two for the probes.
    // A new connection per probe (the old reader) makes 1 + 1 + probes.
    let conns: std::collections::HashSet<u16> = peers.iter().map(|(p, _)| *p).collect();
    assert!(
        conns.len() <= 4,
        "{} connections for {} probes: {peers:?}",
        conns.len(),
        probes.len()
    );
}

/// A server that answers one request at a time holds the tail prefetch
/// until the whole body is sent. The tag read must not wait for that: after
/// a bounded wait the download moves to the tail.
#[test]
fn tag_reads_do_not_wait_for_a_serializing_server() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("audio.flac");
    let data = bytes(8_000_000);
    std::fs::write(&f, &data).unwrap();
    let srv = server(&f);
    srv.set_rate(1024 * 1024); // the whole body: ~8 s
    let url = format!("{}/audio.flac", srv.base_url);
    let mut r = Client::default().stream(&url).unwrap();
    let mut b = vec![0u8; 4096];
    r.read_exact(&mut b).unwrap();
    let t = Instant::now();
    r.seek(SeekFrom::End(-160)).unwrap();
    let mut tag = [0u8; 128];
    r.read_exact(&mut tag).unwrap();
    assert_eq!(&tag[..], &data[8_000_000 - 160..8_000_000 - 32]);
    assert!(
        t.elapsed() < Duration::from_millis(2_500),
        "{:?}",
        t.elapsed()
    );
    // And back to the start (the head cache, then the download again).
    r.seek(SeekFrom::Start(0)).unwrap();
    let mut v = vec![0u8; 300_000];
    r.read_exact(&mut v).unwrap();
    assert_eq!(v, data[..300_000]);
}
