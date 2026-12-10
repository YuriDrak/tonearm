//! Library browsing through the bindings, as the Android screens use it.

use tonearm_ffi::library::{AlbumOrder, TrackOrder};
use tonearm_ffi::{Command, Core};
use tonearm_playback::output::NullOutput;
use tonearm_testkit::{Tags, track};

#[test]
fn browse_search_home_and_queue_move() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for (album, artist, year, n) in [("Blue", "Ann", 2001, 2), ("Red", "Bob", 2010, 3)] {
        for i in 0..n {
            let mut t = Tags::basic(&format!("{album} {i}"), artist, album);
            t.track = Some(i + 1);
            t.year = Some(year);
            t.genres = vec![if artist == "Ann" { "Jazz" } else { "Rock" }.into()];
            track(&music, &format!("{album}/{i}.flac"), 1.0, &t);
        }
    }
    let c = Core::open_with(
        dir.path().join("data").to_string_lossy().into_owned(),
        Box::new(NullOutput::new(44_100)),
    )
    .unwrap();
    c.add_music_folder(music.to_string_lossy().into_owned())
        .unwrap();
    let report = c.sync_all();
    assert_eq!(report.len(), 1, "{report:?}");

    let by_year = c.albums_sorted(AlbumOrder::Year, true).unwrap();
    assert_eq!(by_year[0].title, "Red");
    assert_eq!(by_year[0].duration_ms, 3_000);
    let tracks = c.tracks_sorted(TrackOrder::Title, false).unwrap();
    assert_eq!(tracks.len(), 5);
    assert!(tracks[0].album_id.is_some());

    let genres = c.genres().unwrap();
    let jazz = genres.iter().find(|g| g.name == "Jazz").unwrap();
    assert_eq!(c.genre_tracks(jazz.id).unwrap().len(), 2);

    let red = c.album_page(by_year[0].id).unwrap();
    assert_eq!(red.tracks.len(), 3);
    let s = c.search_groups("bob".into(), 10).unwrap();
    assert_eq!(s.artists.len(), 1);
    let bob = c.artist_page(s.artists[0].id).unwrap();
    assert_eq!(bob.albums.len(), 1);
    assert_eq!(bob.tracks.len(), 3);

    let home = c.home_rows(10).unwrap();
    assert_eq!(home.album_count, 2);
    assert_eq!(home.track_count, 5);
    assert_eq!(home.recently_added.len(), 2);

    c.play_tracks(red.tracks.iter().map(|t| t.id).collect(), 0)
        .unwrap();
    c.command(Command::Pause).unwrap();
    let q = c.queue();
    c.command(Command::Move {
        uid: q[0].uid.clone(),
        to: 2,
    })
    .unwrap();
    assert_eq!(c.queue()[2].uid, q[0].uid);

    let id = c.save_queue_as_playlist("Mix".into()).unwrap();
    let page = c.playlist_page(id).unwrap();
    assert_eq!((page.tracks.len(), page.unmatched), (3, 0));
    assert_eq!(c.playlists().unwrap().len(), 1);
    c.delete_playlist(id).unwrap();
    assert!(c.playlists().unwrap().is_empty());
    c.shutdown();
}
