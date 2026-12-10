//! Subsonic provider against an in-process fake server: sync, removals,
//! compatibility mode, auth variants, version check, and streaming through
//! the range reader.

use std::io::{Read, Seek, SeekFrom};
use tonearm_core::model::{
    LibraryFilter, NewProvider, Page, ProviderFlags, ProviderKind, SortOrder, TrackSort,
};
use tonearm_library::Database;
use tonearm_sources::http::Client;
use tonearm_sources::subsonic::{self, SubsonicConfig, SubsonicError};
use tonearm_sources::sync::SyncMode;
use tonearm_testkit::servers::{FakeSong, SubsonicFakeOptions, subsonic as fake};
use tonearm_testkit::{Audio, write_audio};

fn songs(dir: &std::path::Path, n: usize) -> Vec<FakeSong> {
    (0..n)
        .map(|i| {
            let file = dir.join(format!("s{i}.flac"));
            write_audio(&file, &Audio::secs(0.5 + i as f64 * 0.1)).unwrap();
            FakeSong {
                id: format!("song-{i}"),
                title: format!("Song {i}"),
                artist: if i < 3 { "Alpha".into() } else { "Beta".into() },
                album: if i < 3 {
                    "First".into()
                } else {
                    "Second".into()
                },
                album_id: if i < 3 { "al-1".into() } else { "al-2".into() },
                track: i as u32 + 1,
                duration_s: 1,
                folder: if i < 3 { "1".into() } else { "2".into() },
                file,
            }
        })
        .collect()
}

fn provider(db: &Database, cfg: &SubsonicConfig) -> tonearm_core::model::Provider {
    db.create_provider(&NewProvider {
        kind: ProviderKind::Subsonic,
        name: "Navidrome".into(),
        config: serde_json::to_value(cfg).unwrap(),
        secret_ref: None,
        flags: ProviderFlags::default(),
    })
    .unwrap()
}

fn cfg(url: &str) -> SubsonicConfig {
    SubsonicConfig {
        base_url: url.into(),
        username: "ann".into(),
        ..Default::default()
    }
}

fn titles(db: &Database) -> Vec<String> {
    db.tracks(
        &LibraryFilter::default(),
        TrackSort::Title,
        SortOrder::Asc,
        Page::new(0, 100),
    )
    .unwrap()
    .into_iter()
    .map(|t| t.title)
    .collect()
}

#[test]
fn sync_resync_and_removals() {
    let dir = tempfile::tempdir().unwrap();
    let all = songs(dir.path(), 5);
    let server = fake(all.clone(), "ann", "pw", SubsonicFakeOptions::default());
    let db = Database::open_in_memory().unwrap();
    let mut p = provider(&db, &cfg(&server.base_url));

    let r = subsonic::sync(
        &db,
        &p,
        "pw",
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files_found, r.added, r.removed), (5, 5, 0), "{r:?}");
    assert_eq!(titles(&db).len(), 5);
    let libs = db.libraries(p.id).unwrap();
    assert_eq!(libs.len(), 2, "one library per music folder");
    let albums = db
        .albums(
            &LibraryFilter::default(),
            Default::default(),
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();
    assert_eq!(albums.len(), 2);
    assert_eq!(
        db.sync_state(p.id).unwrap().last_result.as_deref(),
        Some("ok")
    );

    // Same listing again: updates, nothing removed.
    let r = subsonic::sync(
        &db,
        &p,
        "pw",
        SyncMode::Differential,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.added, r.updated, r.removed), (0, 5, 0));

    // A song deleted on the server disappears after the next sync.
    let fewer = fake(
        all[..4].to_vec(),
        "ann",
        "pw",
        SubsonicFakeOptions::default(),
    );
    p.config = serde_json::to_value(cfg(&fewer.base_url)).unwrap();
    db.update_provider(&p).unwrap();
    let r = subsonic::sync(
        &db,
        &p,
        "pw",
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.removed, 1);
    assert!(!titles(&db).contains(&"Song 4".to_owned()));
}

#[test]
fn compatibility_mode_walks_albums() {
    let dir = tempfile::tempdir().unwrap();
    let opts = SubsonicFakeOptions {
        strict_search: true,
        ..Default::default()
    };
    let server = fake(songs(dir.path(), 5), "ann", "pw", opts);
    let db = Database::open_in_memory().unwrap();
    // Fast mode finds nothing on a strict server…
    let p = provider(&db, &cfg(&server.base_url));
    let r = subsonic::sync(
        &db,
        &p,
        "pw",
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files_found, 0);
    // …compatibility mode finds everything.
    let mut c = cfg(&server.base_url);
    c.compatibility_mode = true;
    let mut p = p;
    p.config = serde_json::to_value(&c).unwrap();
    db.update_provider(&p).unwrap();
    let r = subsonic::sync(
        &db,
        &p,
        "pw",
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files_found, 5);
    assert!(server.request_count("getAlbum.view") >= 2);
}

#[test]
fn auth_variants_and_version_check() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::default();
    let server = fake(
        songs(dir.path(), 1),
        "ann",
        "pw",
        SubsonicFakeOptions::default(),
    );
    let info = subsonic::ping(&client, &cfg(&server.base_url), "pw").unwrap();
    assert!(info.open_subsonic);
    assert_eq!(info.server_type.as_deref(), Some("fakesonic"));
    assert!(matches!(
        subsonic::ping(&client, &cfg(&server.base_url), "nope"),
        Err(SubsonicError::Auth)
    ));

    let ldap = fake(
        songs(dir.path(), 1),
        "ann",
        "pw",
        SubsonicFakeOptions {
            legacy_only: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        subsonic::ping(&client, &cfg(&ldap.base_url), "pw"),
        Err(SubsonicError::Auth)
    ));
    let legacy = SubsonicConfig {
        legacy_auth: true,
        ..cfg(&ldap.base_url)
    };
    assert!(subsonic::ping(&client, &legacy, "pw").is_ok());

    let old = fake(
        vec![],
        "ann",
        "pw",
        SubsonicFakeOptions {
            api_version: Some("1.12.0".into()),
            ..Default::default()
        },
    );
    assert!(
        matches!(subsonic::ping(&client, &cfg(&old.base_url), "pw"), Err(SubsonicError::TooOld(v)) if v == "1.12.0")
    );

    let down = SubsonicConfig {
        base_url: "http://127.0.0.1:1".into(),
        ..cfg("")
    };
    assert!(matches!(
        subsonic::ping(&client, &down, "pw"),
        Err(SubsonicError::Http(_))
    ));
}

#[test]
fn range_reader_streams_and_seeks() {
    let dir = tempfile::tempdir().unwrap();
    let all = songs(dir.path(), 1);
    // Make the file larger than one range chunk.
    write_audio(&all[0].file, &Audio::secs(4.0)).unwrap();
    let want = std::fs::read(&all[0].file).unwrap();
    assert!(want.len() > 300_000);
    let server = fake(all, "ann", "pw", SubsonicFakeOptions::default());
    let url = subsonic::stream_url(&cfg(&server.base_url), "pw", "song-0");

    let mut r = Client::default().reader(&url).unwrap();
    assert!(r.is_seekable());
    assert_eq!(r.len(), Some(want.len() as u64));
    assert_eq!(r.content_type(), Some("audio/flac"));
    let mut got = Vec::new();
    r.read_to_end(&mut got).unwrap();
    assert!(got == want, "byte-exact");

    r.seek(SeekFrom::Start(300_000)).unwrap();
    let mut buf = [0u8; 1000];
    r.read_exact(&mut buf).unwrap();
    assert_eq!(&buf[..], &want[300_000..301_000]);
    r.seek(SeekFrom::End(-10)).unwrap();
    let mut tail = Vec::new();
    r.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, want[want.len() - 10..]);
}
