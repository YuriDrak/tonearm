//! Jellyfin and Emby providers against an in-process fake server.

use std::io::Read;
use tonearm_core::model::{LibraryFilter, NewProvider, ProviderFlags, ProviderKind};
use tonearm_library::Database;
use tonearm_sources::http::Client;
use tonearm_sources::jellyfin::{self, Flavor, JellyfinConfig, JellyfinError};
use tonearm_sources::sync::SyncMode;
use tonearm_testkit::servers::{FakeSong, JellyfinFakeOptions, jellyfin as fake};
use tonearm_testkit::{Audio, write_audio};

fn songs(dir: &std::path::Path, n: usize) -> Vec<FakeSong> {
    (0..n)
        .map(|i| {
            let file = dir.join(format!("{i}.flac"));
            write_audio(&file, &Audio::secs(0.3)).unwrap();
            FakeSong {
                id: format!("item{i}"),
                title: format!("Track {i}"),
                artist: "Band".into(),
                album: format!("Album {}", i % 2),
                album_id: format!("alb{}", i % 2),
                track: i as u32 + 1,
                duration_s: 200,
                folder: if i < 4 { "a".into() } else { "b".into() },
                file,
            }
        })
        .collect()
}

fn run(flavor: Flavor) {
    let dir = tempfile::tempdir().unwrap();
    let opts = JellyfinFakeOptions {
        emby: flavor == Flavor::Emby,
        quick_connect: false,
    };
    let server = fake(songs(dir.path(), 6), "ann", "pw", opts);
    let client = Client::default();
    let mut cfg = JellyfinConfig {
        flavor,
        base_url: server.base_url.clone(),
        username: "ann".into(),
        device_id: "dev-1".into(),
        ..Default::default()
    };
    let info = jellyfin::server_info(&client, &cfg).unwrap();
    assert_eq!(
        info.product,
        if flavor == Flavor::Emby {
            "Emby Server"
        } else {
            "Jellyfin Server"
        }
    );
    assert!(matches!(
        jellyfin::login(&client, &cfg, "bad"),
        Err(JellyfinError::Auth)
    ));
    let login = jellyfin::login(&client, &cfg, "pw").unwrap();
    cfg.user_id = login.user_id.clone();

    let views = jellyfin::views(&client, &cfg, &login.token).unwrap();
    assert_eq!(views.len(), 2, "only music views");

    let db = Database::open_in_memory().unwrap();
    cfg.excluded_libraries = vec!["view-b".into()];
    let p = db
        .create_provider(&NewProvider {
            kind: if flavor == Flavor::Emby {
                ProviderKind::Emby
            } else {
                ProviderKind::Jellyfin
            },
            name: "JF".into(),
            config: serde_json::to_value(&cfg).unwrap(),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })
        .unwrap();
    let r = jellyfin::sync(
        &db,
        &p,
        &login.token,
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.added, 4, "excluded library skipped: {r:?}");
    let t = db.find_track(p.id, "item1").unwrap().unwrap();
    assert_eq!((t.duration_ms, t.track_no), (Some(200_000), Some(2)));
    assert_eq!(t.album_title.as_deref(), Some("Album 1"));
    assert_eq!(db.track_count(&LibraryFilter::default()).unwrap(), 4);

    // The stream URL carries the token and serves the original file.
    let mut body = Vec::new();
    client
        .reader(&jellyfin::stream_url(&cfg, &login.token, "item1"))
        .unwrap()
        .read_to_end(&mut body)
        .unwrap();
    assert_eq!(body, std::fs::read(dir.path().join("1.flac")).unwrap());
    assert!(
        jellyfin::sync(
            &db,
            &p,
            "stale-token",
            SyncMode::Full,
            &Default::default(),
            &mut |_| {}
        )
        .is_err()
    );
}

#[test]
fn jellyfin_login_sync_and_stream() {
    run(Flavor::Jellyfin);
}

#[test]
fn emby_login_sync_and_stream() {
    run(Flavor::Emby);
}

#[test]
fn quick_connect() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::default();
    let off = fake(
        songs(dir.path(), 1),
        "ann",
        "pw",
        JellyfinFakeOptions::default(),
    );
    let cfg = JellyfinConfig {
        base_url: off.base_url.clone(),
        ..Default::default()
    };
    assert!(matches!(
        jellyfin::quick_connect_start(&client, &cfg),
        Err(JellyfinError::QuickConnectDisabled)
    ));

    let on = fake(
        songs(dir.path(), 1),
        "ann",
        "pw",
        JellyfinFakeOptions {
            quick_connect: true,
            ..Default::default()
        },
    );
    let cfg = JellyfinConfig {
        base_url: on.base_url.clone(),
        ..Default::default()
    };
    let qc = jellyfin::quick_connect_start(&client, &cfg).unwrap();
    assert_eq!(qc.code, "123456");
    assert!(
        jellyfin::quick_connect_poll(&client, &cfg, &qc)
            .unwrap()
            .is_none(),
        "not approved yet"
    );
    let login = jellyfin::quick_connect_poll(&client, &cfg, &qc)
        .unwrap()
        .expect("approved");
    assert_eq!(login.user_id, "user-1");
}
