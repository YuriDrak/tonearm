//! WebDAV provider against an in-process fake server over a real folder tree.

use std::io::Read;
use tonearm_core::model::{LibraryFilter, NewProvider, ProviderFlags, ProviderKind};
use tonearm_library::Database;
use tonearm_sources::http::Client;
use tonearm_sources::sync::SyncMode;
use tonearm_sources::webdav::{self, WebDavConfig, WebDavError};
use tonearm_testkit::{Tags, servers, touch_later, track};

#[test]
fn sync_changes_removals_and_streaming() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("share");
    let mut tags = Tags::basic("Café", "Ünïcode Artist", "Spaced Album");
    tags.track = Some(1);
    let a = track(&root, "Music/Spaced Album/01 Café.flac", 0.5, &tags);
    track(
        &root,
        "Music/Spaced Album/02 Two.flac",
        0.5,
        &Tags::basic("Two", "Ünïcode Artist", "Spaced Album"),
    );
    track(
        &root,
        "Music/Other/x.wav",
        0.5,
        &Tags::basic("Wave", "W", "W"),
    );
    track(
        &root,
        "Music/Private/secret.flac",
        0.5,
        &Tags::basic("Hidden", "H", "H"),
    );
    std::fs::write(root.join("Music/notes.txt"), "not audio").unwrap();
    let server = servers::webdav(root.clone(), "ann", "p@ss word");

    let cfg = WebDavConfig {
        base_url: format!("{}/dav/Music/", server.base_url),
        username: "ann".into(),
        exclude: vec!["/dav/Music/Private".into()],
        ..Default::default()
    };
    let client = Client::default();
    let bad = webdav::list(&client, &cfg, Some("wrong"), "/dav/Music/");
    assert!(matches!(bad, Err(WebDavError::Auth)), "{bad:?}");
    let top = webdav::list(&client, &cfg, Some("p@ss word"), "/dav/Music/").unwrap();
    assert_eq!(top.iter().filter(|e| e.is_dir).count(), 3);

    let db = Database::open_in_memory().unwrap();
    let p = db
        .create_provider(&NewProvider {
            kind: ProviderKind::Webdav,
            name: "Cloud".into(),
            config: serde_json::to_value(&cfg).unwrap(),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })
        .unwrap();
    let pw = Some("p@ss word");
    let r = webdav::sync(
        &db,
        &p,
        pw,
        SyncMode::Differential,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.added, r.failed), (3, 0), "{r:?}");
    let t = db
        .find_track(p.id, "/dav/Music/Spaced Album/01 Café.flac")
        .unwrap()
        .expect("unicode path kept");
    assert_eq!(
        (t.title.as_str(), t.artist_display.as_str()),
        ("Café", "Ünïcode Artist")
    );
    assert_eq!(t.album_title.as_deref(), Some("Spaced Album"));

    // Nothing changed: nothing re-read.
    let r = webdav::sync(
        &db,
        &p,
        pw,
        SyncMode::Differential,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.unchanged, r.added, r.updated), (3, 0, 0));
    let gets = server.request_count("GET ");

    // A modified file is re-read; a deleted one disappears.
    touch_later(&a, 120).unwrap();
    std::fs::remove_file(root.join("Music/Other/x.wav")).unwrap();
    let r = webdav::sync(
        &db,
        &p,
        pw,
        SyncMode::Differential,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.updated, r.removed, r.unchanged), (1, 1, 1));
    assert!(server.request_count("GET ") > gets);
    assert_eq!(db.track_count(&LibraryFilter::default()).unwrap(), 2);

    // The stream URL plays the file byte for byte.
    let mut body = Vec::new();
    client
        .reader(&webdav::stream_url(&cfg, pw, &t.remote_id).unwrap())
        .unwrap()
        .read_to_end(&mut body)
        .unwrap();
    assert_eq!(body, std::fs::read(&a).unwrap());
}
