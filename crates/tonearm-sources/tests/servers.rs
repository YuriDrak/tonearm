//! Plex, Audiobookshelf and Kodi providers against in-process fake servers:
//! sign-in, sync and streaming.

use std::io::Read;
use tonearm_core::model::{MediaKind, NewProvider, Provider, ProviderFlags, ProviderKind};
use tonearm_library::Database;
use tonearm_sources::audiobookshelf::{self, AbsConfig, AbsError};
use tonearm_sources::http::Client;
use tonearm_sources::kodi::{self, KodiConfig, KodiError};
use tonearm_sources::plex::{self, PlexConfig, PlexError};
use tonearm_sources::sync::SyncMode;
use tonearm_testkit::servers::{self, FakeSong, PLEX_TOKEN};
use tonearm_testkit::{Audio, write_audio};

fn songs(dir: &std::path::Path, n: usize) -> Vec<FakeSong> {
    (0..n)
        .map(|i| {
            let file = dir.join(format!("Song {i}.flac"));
            write_audio(&file, &Audio::secs(0.3)).unwrap();
            FakeSong {
                id: format!("{}", 100 + i),
                title: format!("Song {i}"),
                artist: "Writer".into(),
                album: format!("Book {}", i % 2),
                album_id: format!("b{}", i % 2),
                track: i as u32 + 1,
                duration_s: 60,
                folder: format!("{}", i % 2 + 1),
                file,
            }
        })
        .collect()
}

fn provider(db: &Database, kind: ProviderKind, cfg: serde_json::Value) -> Provider {
    db.create_provider(&NewProvider {
        kind,
        name: "S".into(),
        config: cfg,
        secret_ref: None,
        flags: ProviderFlags::default(),
    })
    .unwrap()
}

fn fetch(url: &str) -> Vec<u8> {
    let mut b = Vec::new();
    Client::default()
        .reader(url)
        .unwrap()
        .read_to_end(&mut b)
        .unwrap();
    b
}

#[test]
fn plex_pin_signin_servers_sync_and_stream() {
    let dir = tempfile::tempdir().unwrap();
    let all = songs(dir.path(), 4);
    let fake = servers::plex(all.clone());
    let client = Client::default();

    // Browser sign-in: PIN, then poll until approved.
    let pin = plex::pin_start(&client, &fake.base_url, "cid-1").unwrap();
    assert_eq!(pin.code, "ABCD");
    assert!(pin.auth_url("cid-1").contains("code=ABCD"));
    assert_eq!(
        plex::pin_poll(&client, &fake.base_url, "cid-1", &pin).unwrap(),
        None
    );
    let token = plex::pin_poll(&client, &fake.base_url, "cid-1", &pin)
        .unwrap()
        .expect("approved");

    // Pick the server; local connections come first.
    let srv = plex::servers(&client, &fake.base_url, "cid-1", &token).unwrap();
    assert_eq!(srv.len(), 1);
    assert_eq!(srv[0].uris[0], fake.base_url);

    let cfg = PlexConfig {
        base_url: srv[0].uris[0].clone(),
        client_id: "cid-1".into(),
        ..Default::default()
    };
    assert_eq!(
        plex::identity(&client, &cfg, &token).unwrap().machine_id,
        "pms-1"
    );
    assert!(matches!(
        plex::identity(&client, &cfg, "bad"),
        Err(PlexError::Auth)
    ));

    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Plex, serde_json::to_value(&cfg).unwrap());
    let r = plex::sync(
        &db,
        &p,
        PLEX_TOKEN,
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.added, 4);
    assert_eq!(db.libraries(p.id).unwrap().len(), 2, "music sections only");
    let t = db.find_track(p.id, "101").unwrap().unwrap();
    assert_eq!(
        (t.duration_ms, t.album_title.as_deref()),
        (Some(60_000), Some("Book 1"))
    );
    let body = fetch(&plex::stream_url(&cfg, &token, t.path.as_deref().unwrap()));
    assert_eq!(body, std::fs::read(&all[1].file).unwrap());
}

#[test]
fn audiobookshelf_books_become_audiobook_albums() {
    let dir = tempfile::tempdir().unwrap();
    let all = songs(dir.path(), 3);
    let fake = servers::audiobookshelf(all.clone(), "ann", "pw");
    let client = Client::default();
    let cfg = AbsConfig {
        base_url: fake.base_url.clone(),
        username: "ann".into(),
        ..Default::default()
    };
    assert_eq!(audiobookshelf::status(&client, &cfg).unwrap(), "2.17.0");
    assert!(matches!(
        audiobookshelf::login(&client, &cfg, "no"),
        Err(AbsError::Auth)
    ));
    let token = audiobookshelf::login(&client, &cfg, "pw").unwrap();

    let db = Database::open_in_memory().unwrap();
    let p = provider(
        &db,
        ProviderKind::Audiobookshelf,
        serde_json::to_value(&cfg).unwrap(),
    );
    let r = audiobookshelf::sync(
        &db,
        &p,
        &token,
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.added, 3);
    let libs = db.libraries(p.id).unwrap();
    assert_eq!(libs.len(), 1, "podcast libraries skipped");
    assert_eq!(libs[0].media_kind, MediaKind::Audiobook);
    let t = db.find_track(p.id, "book-1/100").unwrap().unwrap();
    assert_eq!(t.album_title.as_deref(), Some("Book 0"));
    assert_eq!(
        t.artist_display, "Writer",
        "narrators are performers, not main artists"
    );
    let body = fetch(&audiobookshelf::stream_url(&cfg, &token, "book-1/100").unwrap());
    assert_eq!(body, std::fs::read(&all[0].file).unwrap());
    audiobookshelf::report_progress(&client, &cfg, &token, "book-1", 30.0, 120.0).unwrap();
}

#[test]
fn kodi_jsonrpc_sync_and_vfs_stream() {
    let dir = tempfile::tempdir().unwrap();
    let all = songs(dir.path(), 3);
    let fake = servers::kodi(all.clone(), "kodi", "pass word", 13);
    let client = Client::default();
    let cfg = KodiConfig {
        base_url: fake.base_url.clone(),
        username: "kodi".into(),
    };
    assert_eq!(
        kodi::version(&client, &cfg, Some("pass word")).unwrap(),
        "13.0"
    );
    assert!(matches!(
        kodi::version(&client, &cfg, Some("x")),
        Err(KodiError::Auth)
    ));
    let old = servers::kodi(vec![], "kodi", "pw", 11);
    let oldcfg = KodiConfig {
        base_url: old.base_url.clone(),
        username: "kodi".into(),
    };
    assert!(matches!(
        kodi::version(&client, &oldcfg, Some("pw")),
        Err(KodiError::TooOld(11))
    ));

    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Kodi, serde_json::to_value(&cfg).unwrap());
    let r = kodi::sync(
        &db,
        &p,
        Some("pass word"),
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.added, 3);
    let t = db.find_track(p.id, "2").unwrap().unwrap();
    assert_eq!(t.title, "Song 1");
    // The file name has a space; the password too.
    let body =
        fetch(&kodi::stream_url(&cfg, Some("pass word"), t.path.as_deref().unwrap()).unwrap());
    assert_eq!(body, std::fs::read(&all[1].file).unwrap());
}
