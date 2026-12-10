//! Remote sources through the app: add (tested before saving), secrets kept
//! out of the database, sync, and playback streamed over HTTP.

use std::time::{Duration, Instant};
use tonearm_app::sources::SourceErrorKind;
use tonearm_app::{AppConfig, AppCore, Playback, PlayerOptions};
use tonearm_core::model::{LibraryFilter, Page, ProviderKind, SortOrder, TrackSort};
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_testkit::servers::{FakeSong, SubsonicFakeOptions, subsonic};
use tonearm_testkit::{Audio, as_f32, write_audio};

#[test]
fn subsonic_source_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(1.2);
    let files: Vec<_> = (0..2)
        .map(|i| {
            let f = dir.path().join(format!("srv/{i}.flac"));
            write_audio(&f, &a).unwrap();
            f
        })
        .collect();
    let songs: Vec<FakeSong> = files
        .iter()
        .enumerate()
        .map(|(i, f)| FakeSong {
            id: format!("id{i}"),
            title: format!("Remote {i}"),
            artist: "Server Band".into(),
            album: "On Air".into(),
            album_id: "al".into(),
            track: i as u32 + 1,
            duration_s: 1,
            folder: "1".into(),
            file: f.clone(),
        })
        .collect();
    let server = subsonic(songs, "ann", "s3cret", SubsonicFakeOptions::default());

    let out = CaptureOutput::new(44_100, CaptureMode::Exact);
    let rec = out.recording();
    let mut opts = PlayerOptions::default();
    opts.engine.transitions.transport_fade_ms = 0;
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: opts,
        },
        Box::new(out),
    )
    .unwrap();

    let cfg = serde_json::json!({"base_url": server.base_url, "username": "ann"});
    let err = core
        .add_source(ProviderKind::Subsonic, "Home", cfg.clone(), Some("wrong"))
        .unwrap_err();
    assert_eq!(err.kind, SourceErrorKind::Auth);
    assert!(
        core.sources().unwrap().is_empty(),
        "nothing saved after a failed test"
    );

    let (id, about) = core
        .add_source(ProviderKind::Subsonic, "Home", cfg, Some("s3cret"))
        .unwrap();
    assert!(about.contains("OpenSubsonic"), "{about}");
    let p = core.library().get_provider(id).unwrap();
    assert!(
        !p.config.to_string().contains("s3cret"),
        "password not in the provider record"
    );
    let secrets = std::fs::read_to_string(dir.path().join("data/secrets.json")).unwrap();
    assert!(secrets.contains("s3cret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let r = core
        .sync_source(id, false, &Default::default(), &mut |_| {})
        .unwrap();
    assert_eq!(r.added, 2);
    let tracks = core
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();
    assert_eq!(tracks.len(), 2);

    // Both tracks stream over HTTP, gaplessly, bit-exact.
    core.play_tracks(&tracks, 0).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while core.player().snapshot().playback != Playback::Stopped || rec.lock().unwrap().is_empty() {
        assert!(Instant::now() < end, "playback did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    let want = as_f32(&a.samples());
    let got = rec.lock().unwrap().clone();
    assert_eq!(got.len(), want.len() * 2);
    assert!(got[..want.len()] == want[..] && got[want.len()..] == want[..]);
    assert!(server.request_count("download.view") >= 2);

    core.remove_source(id).unwrap();
    assert!(core.sources().unwrap().is_empty());
    assert!(
        !std::fs::read_to_string(dir.path().join("data/secrets.json"))
            .unwrap()
            .contains("s3cret")
    );
    core.shutdown();
}

#[test]
fn jellyfin_source_stores_a_token_not_the_password() {
    use tonearm_testkit::servers::{JellyfinFakeOptions, jellyfin};
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("srv/a.flac");
    write_audio(&f, &Audio::secs(0.5)).unwrap();
    let song = FakeSong {
        id: "it1".into(),
        title: "JF song".into(),
        artist: "JF band".into(),
        album: "JF album".into(),
        album_id: "a1".into(),
        track: 1,
        duration_s: 1,
        folder: "m".into(),
        file: f,
    };
    let server = jellyfin(vec![song], "ann", "hunter2", JellyfinFakeOptions::default());
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(tonearm_playback::output::NullOutput::new(44_100)),
    )
    .unwrap();
    let cfg = serde_json::json!({"base_url": server.base_url, "username": "ann"});
    let (id, about) = core
        .add_source(ProviderKind::Jellyfin, "JF", cfg, Some("hunter2"))
        .unwrap();
    assert!(about.starts_with("Jellyfin Server"), "{about}");
    let secrets = std::fs::read_to_string(dir.path().join("data/secrets.json")).unwrap();
    assert!(secrets.contains("tok-123") && !secrets.contains("hunter2"));
    let p = core.library().get_provider(id).unwrap();
    assert_eq!(p.config["user_id"], "user-1");
    assert_eq!(
        core.sync_source(id, true, &Default::default(), &mut |_| {})
            .unwrap()
            .added,
        1
    );
    let tracks = core
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();
    core.play_tracks(&tracks, 0).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while core.player().snapshot().playback != Playback::Playing {
        assert!(Instant::now() < end, "did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        core.player().stats().unwrap().frames_out > 0,
        "audio flowed"
    );
    core.shutdown();
}
