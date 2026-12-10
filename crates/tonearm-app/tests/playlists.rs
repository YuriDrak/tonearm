//! Playlists through the app: M3U import against a scanned library, playing a
//! playlist, saving the queue, and exporting back to M3U.

use std::path::PathBuf;
use std::time::{Duration, Instant};
use tonearm_app::{AppConfig, AppCore, Playback, PlayerCommand, PlayerOptions, m3u};
use tonearm_playback::output::NullOutput;
use tonearm_testkit::{Tags, track};

#[test]
fn import_play_save_and_export() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    let mut paths: Vec<PathBuf> = Vec::new();
    for i in 0..3 {
        paths.push(track(
            &music,
            &format!("album/{i}.flac"),
            5.0,
            &Tags::basic(&format!("Song {i}"), "Band", "Album"),
        ));
    }
    // A file outside the library, and one that does not exist.
    let outside = track(
        dir.path(),
        "loose/extra.flac",
        5.0,
        &Tags::basic("Extra", "Solo", "None"),
    );
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(NullOutput::new(44_100)),
    )
    .unwrap();
    core.add_music_folder(&music).unwrap();
    core.scan(false, &Default::default(), &mut |_| {}).unwrap();

    let list = music.join("Mix.m3u8");
    std::fs::write(
        &list,
        "#EXTM3U\n#EXTINF:5,Band - Song 2\nalbum/2.flac\n../loose/extra.flac\nalbum/missing.flac\nalbum/0.flac\n",
    )
    .unwrap();
    let (id, matched) = core.import_m3u(&list).unwrap();
    assert_eq!(matched, 2);
    let p = core.library().playlist(id).unwrap();
    assert_eq!((p.name.as_str(), p.entries), ("Mix", 4));
    let titles: Vec<String> = core
        .library()
        .playlist_entries(id)
        .unwrap()
        .iter()
        .map(|e| e.display_title())
        .collect();
    assert_eq!(titles, ["Song 2", "extra", "missing", "Song 0"]);

    // Playing it skips the entry whose file is gone.
    let items = core.playlist_items(id).unwrap();
    assert_eq!(items.len(), 3);
    core.player()
        .command(PlayerCommand::QueueReplace {
            items,
            start_index: 0,
            position_ms: 0,
            play: true,
        })
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while core.player().snapshot().playback != Playback::Playing {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        core.player().snapshot().current.unwrap().item.meta.title,
        "Song 2"
    );

    // Save the queue as a new playlist; library tracks stay linked.
    let saved = core.save_queue_as_playlist("From queue").unwrap();
    let e = core.library().playlist_entries(saved).unwrap();
    assert_eq!(e.len(), 3);
    assert!(e[0].track.is_some() && e[1].track.is_none() && e[2].track.is_some());
    assert_eq!(e[1].path.as_deref(), Some(outside.to_str().unwrap()));

    // Export: relative paths under the folder, absolute elsewhere, titles from tags.
    let out = music.join("export.m3u");
    assert_eq!(core.export_m3u(id, &out).unwrap(), 4);
    let text = std::fs::read_to_string(&out).unwrap();
    let back = m3u::parse(&text, Some(&music));
    assert_eq!(back[0].location, paths[2].to_str().unwrap());
    assert_eq!(back[0].title.as_deref(), Some("Band - Song 2"));
    assert_eq!(back[1].location, outside.to_str().unwrap());
    assert!(text.contains("\nalbum/2.flac\n"), "{text}");
    core.shutdown();
}
