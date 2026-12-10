//! Album artwork: embedded covers, folder images, Navidrome and Jellyfin.

use tonearm_app::{AppConfig, AppCore, PlayerOptions};
use tonearm_core::model::{AlbumSort, LibraryFilter, Page, ProviderKind, SortOrder};
use tonearm_playback::output::NullOutput;
use tonearm_testkit::servers::{FakeSong, JellyfinFakeOptions, jellyfin, subsonic};
use tonearm_testkit::{Audio, Tags, embed_cover, png_image, track, write_audio};

fn dims(p: &std::path::Path) -> (u32, u32) {
    let bytes = std::fs::read(p).unwrap();
    assert_eq!(&bytes[..2], &[0xFF, 0xD8], "cached as JPEG");
    image_dims(&bytes)
}

/// Width/height from a baseline JPEG SOF0/SOF2 marker.
fn image_dims(b: &[u8]) -> (u32, u32) {
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if m == 0xC0 || m == 0xC2 {
            return (
                u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32,
                u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32,
            );
        }
        i += 2 + len;
    }
    (0, 0)
}

fn open(dir: &std::path::Path) -> AppCore {
    AppCore::open(
        AppConfig {
            data_dir: dir.join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(NullOutput::new(44_100)),
    )
    .unwrap()
}

fn album_id(core: &AppCore, title: &str) -> tonearm_core::AlbumId {
    core.library()
        .albums(
            &LibraryFilter::default(),
            AlbumSort::Title,
            SortOrder::Asc,
            Page::new(0, 50),
        )
        .unwrap()
        .into_iter()
        .find(|a| a.title == title)
        .unwrap_or_else(|| panic!("album {title}"))
        .id
}

#[test]
fn local_albums_embedded_folder_and_missing() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    let a = track(
        &music,
        "A/01.flac",
        0.2,
        &Tags::basic("One", "X", "Embedded"),
    );
    embed_cover(&a, &png_image(600, 400)).unwrap();
    track(&music, "B/01.flac", 0.2, &Tags::basic("Two", "Y", "Folder"));
    std::fs::write(music.join("B/cover.png"), png_image(500, 500)).unwrap();
    track(&music, "C/01.flac", 0.2, &Tags::basic("Three", "Z", "Bare"));
    let core = open(dir.path());
    core.add_music_folder(&music).unwrap();
    core.scan(false, &Default::default(), &mut |_| {}).unwrap();

    let p = core
        .album_art(album_id(&core, "Embedded"), 300)
        .expect("embedded cover");
    assert_eq!(dims(&p), (300, 200));
    let p2 = core.album_art(album_id(&core, "Embedded"), 300).unwrap();
    assert_eq!(p, p2, "served from the cache");
    assert_eq!(
        dims(
            &core
                .album_art(album_id(&core, "Folder"), 300)
                .expect("folder image")
        ),
        (300, 300)
    );
    assert!(core.album_art(album_id(&core, "Bare"), 300).is_none());
    assert!(
        dir.path().join("data/art").read_dir().unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".none2"))
    );
    core.shutdown();
}

#[test]
fn server_albums_navidrome_and_jellyfin() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("s.flac");
    write_audio(&f, &Audio::secs(0.2)).unwrap();
    let song = FakeSong {
        id: "s1".into(),
        title: "Remote".into(),
        artist: "R".into(),
        album: "Served".into(),
        album_id: "alb".into(),
        track: 1,
        duration_s: 1,
        folder: "1".into(),
        file: f,
    };
    let nd = subsonic(vec![song.clone()], "ann", "pw", Default::default());
    let jf = jellyfin(
        vec![FakeSong {
            album: "Jelly".into(),
            ..song
        }],
        "ann",
        "pw",
        JellyfinFakeOptions::default(),
    );
    let core = open(dir.path());
    for (kind, url) in [
        (ProviderKind::Subsonic, &nd.base_url),
        (ProviderKind::Jellyfin, &jf.base_url),
    ] {
        let cfg = serde_json::json!({"base_url": url, "username": "ann"});
        let (id, _) = core.add_source(kind, "S", cfg, Some("pw")).unwrap();
        core.sync_source(id, true, &Default::default(), &mut |_| {})
            .unwrap();
    }
    assert_eq!(
        dims(
            &core
                .album_art(album_id(&core, "Served"), 200)
                .expect("Navidrome cover")
        ),
        (64, 48)
    );
    assert_eq!(
        dims(
            &core
                .album_art(album_id(&core, "Jelly"), 200)
                .expect("Jellyfin image")
        ),
        (80, 80)
    );
    assert_eq!(nd.request_count("getCoverArt.view"), 1);
    core.shutdown();
}
