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

    // A slow link: the source streams MP3 transcodes from the next item on
    // (the fake server sends the file as it is; the request is what counts).
    use tonearm_app::sources::{StreamQuality, stream_quality};
    core.set_stream_quality(id, StreamQuality::Mp3(192))
        .unwrap();
    let p = core.library().get_provider(id).unwrap();
    assert_eq!(stream_quality(&p), StreamQuality::Mp3(192));
    rec.lock().unwrap().clear();
    core.play_tracks(&tracks[..1], 0).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while core.player().snapshot().playback != Playback::Stopped || rec.lock().unwrap().is_empty() {
        assert!(Instant::now() < end, "transcoded playback did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(server.request_count("format=mp3") >= 1);
    assert!(server.request_count("maxBitRate=192") >= 1);
    core.set_stream_quality(id, StreamQuality::Original)
        .unwrap();
    let p = core.library().get_provider(id).unwrap();
    assert_eq!(stream_quality(&p), StreamQuality::Original);
    assert!(p.config.get("transcode").is_none());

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

#[test]
fn plex_audiobookshelf_and_kodi_through_the_app() {
    use std::sync::Arc;
    use tonearm_app::resolve::{LibraryResolver, Resolver, new_item};
    use tonearm_app::sources::{AppOpener, SecretStore};
    use tonearm_playback::MediaOpener;
    use tonearm_playback::decode::Decoder;
    use tonearm_testkit::servers;

    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("srv/one.flac");
    write_audio(&f, &Audio::secs(0.4)).unwrap();
    let song = FakeSong {
        id: "100".into(),
        title: "One".into(),
        artist: "Who".into(),
        album: "What".into(),
        album_id: "w".into(),
        track: 1,
        duration_s: 1,
        folder: "1".into(),
        file: f,
    };
    let plex = servers::plex(vec![song.clone()]);
    let abs = servers::audiobookshelf(vec![song.clone()], "ann", "pw");
    let kodi = servers::kodi(vec![song], "kodi", "kpw", 13);
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(tonearm_playback::output::NullOutput::new(44_100)),
    )
    .unwrap();
    let cases = [
        (
            ProviderKind::Plex,
            serde_json::json!({"base_url": plex.base_url}),
            servers::PLEX_TOKEN,
            "Plex Media Server",
        ),
        (
            ProviderKind::Audiobookshelf,
            serde_json::json!({"base_url": abs.base_url, "username": "ann"}),
            "pw",
            "Audiobookshelf",
        ),
        (
            ProviderKind::Kodi,
            serde_json::json!({"base_url": kodi.base_url, "username": "kodi"}),
            "kpw",
            "Kodi",
        ),
    ];

    for (kind, cfg, secret, about_prefix) in cases {
        let (id, about) = core.add_source(kind, "S", cfg, Some(secret)).unwrap();
        assert!(about.starts_with(about_prefix), "{about}");
        assert_eq!(
            core.sync_source(id, true, &Default::default(), &mut |_| {})
                .unwrap()
                .added,
            1,
            "{kind}"
        );
        let p = core.library().get_provider(id).unwrap();
        let filter = LibraryFilter {
            providers: vec![id],
            ..Default::default()
        };
        let t = core
            .library()
            .tracks(&filter, TrackSort::Title, SortOrder::Asc, Page::new(0, 1))
            .unwrap()
            .remove(0);
        // Resolve and decode exactly as the player does.
        let resolver = LibraryResolver::with_secrets(
            core.library().clone(),
            Arc::new(SecretStore::open(dir.path().join("data/secrets.json"))),
        );
        let r = resolver
            .resolve(&new_item(&p, &t).media)
            .unwrap_or_else(|| panic!("{kind}: unresolvable"));
        let mut d = Decoder::open(
            AppOpener::default().open(&r.locator).unwrap(),
            r.extension.as_deref(),
            44_100,
        )
        .unwrap();
        let mut buf = vec![0f32; 2048];
        assert!(d.read(&mut buf).unwrap() > 0, "{kind}: decodes");
    }

    core.shutdown();
}

/// "Play there" between devices that do not share a source: the target finds
/// the same recording in its own library by ISRC, else by title and artist.
#[test]
fn items_from_another_device_resolve_to_the_same_recording_here() {
    use tonearm_app::resolve::{LibraryResolver, Resolver};
    use tonearm_remote::model::{ItemMeta, MediaHint, MediaRef, SourceRef};
    use tonearm_testkit::{Tags, track};

    let dir = tempfile::tempdir().unwrap();
    let mut tags = Tags::basic("Halle", "Casiopea", "Halle");
    tags.isrc = Some("JPA108500010".into());
    track(
        &dir.path().join("music"),
        "Casiopea/Halle/01.flac",
        1.0,
        &tags,
    );
    track(
        &dir.path().join("music"),
        "Other/01.flac",
        1.0,
        &Tags::basic("Halle", "Someone Else", "Cover Versions"),
    );
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(tonearm_playback::output::NullOutput::new(44_100)),
    )
    .unwrap();
    core.add_music_folder(&dir.path().join("music")).unwrap();
    core.scan(false, &Default::default(), &mut |_| {}).unwrap();
    let resolver = LibraryResolver::new(core.library().clone());

    // A Navidrome item from the phone; this device has no such server.
    let foreign = |hint: MediaHint| MediaRef {
        source: SourceRef {
            kind: "subsonic".into(),
            server: "0123456789abcdef".into(),
        },
        id: "nd-42".into(),
        hint,
    };
    let meta = |artist: &str, ms: u64| ItemMeta {
        title: "halle".into(),
        artist: Some(artist.into()),
        album: Some("Halle".into()),
        duration_ms: Some(ms),
        ..Default::default()
    };
    let path_of = |r: Option<tonearm_app::resolve::Resolved>| r.map(|r| r.locator);

    let by_isrc = foreign(MediaHint {
        isrc: Some("JPA108500010".into()),
        ..Default::default()
    });
    assert!(resolver.resolve(&by_isrc).is_none(), "no exact source here");
    let found = path_of(resolver.resolve_item(&by_isrc, &ItemMeta::default())).unwrap();
    assert!(found.ends_with("Casiopea/Halle/01.flac"), "{found}");

    let plain = foreign(MediaHint::default());
    let found = path_of(resolver.resolve_item(&plain, &meta("CASIOPEA", 1_400))).unwrap();
    assert!(
        found.ends_with("Casiopea/Halle/01.flac"),
        "by title + artist: {found}"
    );
    assert!(
        resolver
            .resolve_item(&plain, &meta("Casiopea", 300_000))
            .is_none(),
        "a different length is a different recording"
    );
    assert!(
        resolver
            .resolve_item(&plain, &meta("Nobody", 1_000))
            .is_none()
    );
}
