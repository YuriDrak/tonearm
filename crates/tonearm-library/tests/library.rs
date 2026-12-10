//! Slice 1 exit tests (ARCHITECTURE.md §16): migrations from empty, CRUD,
//! identity/merge rules, cascades, FTS search, browsing, user data, settings,
//! concurrent access.

use std::sync::Arc;
use std::time::Instant;
use tonearm_core::model::*;
use tonearm_core::settings;
use tonearm_core::{ProviderId, TrackId};
use tonearm_library::{Database, LibraryError, migrate};

fn provider(db: &Database, kind: ProviderKind, name: &str) -> ProviderId {
    db.create_provider(&NewProvider {
        kind,
        name: name.into(),
        config: serde_json::json!({"url": "https://example.invalid"}),
        secret_ref: Some(format!("secret:{name}")),
        flags: ProviderFlags::default(),
    })
    .unwrap()
    .id
}

struct T<'a> {
    rid: &'a str,
    title: &'a str,
    artists: &'a [&'a str],
    album: Option<(&'a str, &'a [&'a str], Option<i32>)>,
    track_no: Option<u32>,
    disc_no: Option<u32>,
    genres: &'a [&'a str],
}

fn input(p: ProviderId, t: T<'_>) -> TrackInput {
    let mut i = TrackInput::new(p, t.rid, t.title);
    i.artists = t.artists.iter().map(|a| ArtistCredit::artist(*a)).collect();
    i.album = t.album.map(|(title, artists, year)| AlbumInput {
        title: title.into(),
        artists: artists.iter().map(|s| (*s).to_owned()).collect(),
        year,
        ..Default::default()
    });
    i.track_no = t.track_no;
    i.disc_no = t.disc_no;
    i.genres = t.genres.iter().map(|g| (*g).to_owned()).collect();
    i.duration_ms = Some(200_000);
    i
}

fn simple(p: ProviderId, rid: &str, title: &str, artist: &str, album: &str) -> TrackInput {
    input(
        p,
        T {
            rid,
            title,
            artists: &[artist],
            album: Some((album, &[], None)),
            track_no: None,
            disc_no: None,
            genres: &[],
        },
    )
}

fn all() -> LibraryFilter {
    LibraryFilter::default()
}

// ------------------------------------------------------------------ schema

#[test]
fn migrates_an_empty_file_and_reopens_without_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    {
        let db = Database::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), migrate::latest_version());
        assert!(db.check().unwrap().is_empty());
        provider(&db, ProviderKind::Local, "Phone");
    }
    let db = Database::open(&path).unwrap();
    assert_eq!(db.schema_version().unwrap(), migrate::latest_version());
    assert_eq!(db.providers().unwrap().len(), 1, "data survives reopen");

    let mut raw = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(migrate::migrate(&mut raw).unwrap(), 0, "nothing pending");
    let journal: String = raw
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
}

#[test]
fn refuses_a_database_from_a_newer_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    drop(Database::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    match Database::open(&path) {
        Err(LibraryError::SchemaTooNew { found: 99, .. }) => {}
        other => panic!("expected SchemaTooNew, got {other:?}"),
    }
}

// ------------------------------------------------------------------ providers

#[test]
fn provider_crud_and_ordering() {
    let db = Database::open_in_memory().unwrap();
    let a = provider(&db, ProviderKind::Subsonic, "Navidrome");
    let b = provider(&db, ProviderKind::Smb, "  NAS   share ");
    let mut pb = db.get_provider(b).unwrap();
    assert_eq!(pb.name, "NAS share", "names are normalised");
    assert_eq!(pb.secret_ref.as_deref(), Some("secret:  NAS   share "));
    assert_eq!(
        db.providers()
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        vec![a, b]
    );

    pb.flags.wifi_only = true;
    pb.config = serde_json::json!({"share": "music"});
    db.update_provider(&pb).unwrap();
    assert_eq!(db.get_provider(b).unwrap(), pb);

    db.reorder_providers(&[b, a]).unwrap();
    assert_eq!(db.providers().unwrap()[0].id, b);

    assert!(db.delete_provider(a).unwrap());
    assert!(!db.delete_provider(a).unwrap());
    assert!(matches!(
        db.get_provider(a),
        Err(LibraryError::NotFound { .. })
    ));
    assert!(
        db.create_provider(&NewProvider {
            kind: ProviderKind::Local,
            name: "   ".into(),
            config: serde_json::json!({}),
            secret_ref: None,
            flags: ProviderFlags::default()
        })
        .is_err()
    );
}

#[test]
fn deleting_a_provider_cascades_everything_including_search() {
    let db = Database::open_in_memory().unwrap();
    let a = provider(&db, ProviderKind::Local, "Phone");
    let b = provider(&db, ProviderKind::Plex, "Plex");
    let ta = db
        .upsert_track(&simple(
            a,
            "1",
            "Yellow Submarine",
            "The Beatles",
            "Revolver",
        ))
        .unwrap()
        .id;
    db.upsert_track(&simple(b, "x", "Yesterday", "The Beatles", "Help!"))
        .unwrap();
    db.record_play(ta, PlayOutcome::Played, 1, 1).unwrap();
    db.upsert_library(a, "/music", "Music", MediaKind::Music)
        .unwrap();

    db.delete_provider(a).unwrap();
    assert!(db.check().unwrap().is_empty());
    assert!(matches!(
        db.get_track(ta),
        Err(LibraryError::NotFound { .. })
    ));
    let r = db.search("yellow revolver", &all(), 10).unwrap();
    assert!(r.is_empty(), "no stale FTS rows: {r:?}");
    let r = db.search("beatles", &all(), 10).unwrap();
    assert_eq!(r.tracks.len(), 1);
    assert_eq!(r.artists.len(), 1, "artist of the other provider remains");
    assert_eq!(r.artists[0].provider_id, b);
}

// ------------------------------------------------------------------ tracks

#[test]
fn upsert_is_idempotent_and_preserves_identity_date_and_user_data() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Subsonic, "Navidrome");
    let mut t = simple(p, "song-1", "Come Together", "The Beatles", "Abbey Road");
    t.date_added = Some(1_000);
    let first = db.upsert_track(&t).unwrap();
    assert!(first.inserted);
    db.set_rating(first.id, Some(8)).unwrap();
    db.set_favourite(first.id, true, 5).unwrap();

    t.title = "Come Together (Remastered)".into();
    t.date_added = Some(9_999);
    t.artists.push(ArtistCredit {
        name: "John Lennon".into(),
        role: ArtistRole::Composer,
    });
    let second = db.upsert_track(&t).unwrap();
    assert_eq!(second.id, first.id);
    assert!(!second.inserted);

    let got = db.get_track(first.id).unwrap();
    assert_eq!(got.title, "Come Together (Remastered)");
    assert_eq!(got.date_added, 1_000, "date added is stable");
    assert_eq!(
        got.artist_display, "The Beatles",
        "composers are not main artists"
    );
    let u = db.track_user(first.id).unwrap();
    assert_eq!(
        (u.rating, u.favourite, u.favourite_at),
        (Some(8), true, Some(5))
    );
    assert_eq!(db.track_count(&all()).unwrap(), 1);
    assert!(db.find_track(p, "song-1").unwrap().is_some());
    assert!(db.find_track(p, "song-2").unwrap().is_none());
}

#[test]
fn albums_artists_and_genres_merge_by_normalised_name_within_a_provider() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let q = provider(&db, ProviderKind::Smb, "NAS");
    let mk = |pid, rid: &str, artist: &str, album: &str, genre: &str| {
        let mut t = simple(pid, rid, "Track", artist, album);
        t.genres = vec![genre.into(), genre.to_uppercase()];
        t
    };
    db.upsert_tracks(&[
        mk(p, "a", "The Beatles", "Abbey Road", "Rock"),
        mk(p, "b", "the  beatles", "abbey  road", "rock"),
        mk(q, "c", "The Beatles", "Abbey Road", "Rock"),
    ])
    .unwrap();
    let albums = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(50))
        .unwrap();
    assert_eq!(albums.len(), 2, "one per provider");
    let mine = albums.iter().find(|a| a.provider_id == p).unwrap();
    assert_eq!(mine.track_count, 2);
    assert_eq!(mine.duration_ms, 400_000);
    let artists = db.artists(&all(), SortOrder::Asc, Page::first(50)).unwrap();
    assert_eq!(artists.len(), 2);
    let genres = db.genres(&all(), Page::first(50)).unwrap();
    assert_eq!(
        genres.iter().map(|g| g.track_count).collect::<Vec<_>>(),
        vec![2, 1],
        "case-only duplicates merge"
    );
}

#[test]
fn server_albums_are_identified_by_remote_id() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Jellyfin, "Jellyfin");
    let mut a = simple(p, "1", "Intro", "X", "Greatest Hits");
    a.album.as_mut().unwrap().remote_id = Some("alb-1".into());
    let mut b = simple(p, "2", "Intro", "Y", "Greatest Hits");
    b.album.as_mut().unwrap().remote_id = Some("alb-2".into());
    db.upsert_tracks(&[a, b]).unwrap();
    assert_eq!(
        db.albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn album_detail_orders_by_disc_then_track() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let mk = |rid, title, disc, track| {
        input(
            p,
            T {
                rid,
                title,
                artists: &["Pink Floyd"],
                album: Some(("The Wall", &["Pink Floyd"], Some(1979))),
                track_no: track,
                disc_no: disc,
                genres: &[],
            },
        )
    };
    db.upsert_tracks(&[
        mk("4", "Hey You", Some(2), Some(1)),
        mk("2", "The Thin Ice", Some(1), Some(2)),
        mk("1", "In the Flesh?", Some(1), Some(1)),
        mk("5", "Bonus", None, None),
    ])
    .unwrap();
    let id = db.find_track(p, "1").unwrap().unwrap().album_id.unwrap();
    let d = db.album(id).unwrap();
    let titles: Vec<_> = d.tracks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(
        titles,
        ["In the Flesh?", "The Thin Ice", "Bonus", "Hey You"]
    );
    assert_eq!(d.album.year, Some(1979));
    assert_eq!(d.album.artist_display, "Pink Floyd");
}

#[test]
fn sorting_ignores_articles_and_puts_missing_years_last() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let mk = |rid, artist, album, year| {
        input(
            p,
            T {
                rid,
                title: "x",
                artists: &[artist],
                album: Some((album, &[], year)),
                track_no: None,
                disc_no: None,
                genres: &[],
            },
        )
    };
    db.upsert_tracks(&[
        mk("1", "The Beatles", "Abbey Road", Some(1969)),
        mk("2", "ABBA", "Arrival", Some(1976)),
        mk("3", "Coldplay", "Parachutes", None),
    ])
    .unwrap();
    let by_artist: Vec<_> = db
        .albums(&all(), AlbumSort::Artist, SortOrder::Asc, Page::first(10))
        .unwrap()
        .into_iter()
        .map(|a| a.artist_display)
        .collect();
    assert_eq!(by_artist, ["ABBA", "The Beatles", "Coldplay"]);
    for order in [SortOrder::Asc, SortOrder::Desc] {
        let years: Vec<_> = db
            .albums(&all(), AlbumSort::Year, order, Page::first(10))
            .unwrap()
            .into_iter()
            .map(|a| a.year)
            .collect();
        assert_eq!(years.last(), Some(&None), "{order:?}");
    }
    let page2 = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::new(1, 1))
        .unwrap();
    assert_eq!(page2[0].title, "Arrival");
}

#[test]
fn excluded_libraries_and_filters_hide_tracks_everywhere() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let music = db
        .upsert_library(p, "/Music", "Music", MediaKind::Music)
        .unwrap();
    let books = db
        .upsert_library(p, "/Books", "Books", MediaKind::Audiobook)
        .unwrap();
    let mut a = simple(p, "a", "Song", "Band", "Album");
    a.library_id = Some(music.id);
    let mut b = simple(p, "b", "Chapter One", "Narrator", "Novel");
    b.library_id = Some(books.id);
    db.upsert_tracks(&[a, b]).unwrap();

    let only_books = LibraryFilter {
        media_kind: Some(MediaKind::Audiobook),
        ..Default::default()
    };
    assert_eq!(db.track_count(&only_books).unwrap(), 1);
    db.set_library_flags(books.id, true, false).unwrap();
    assert_eq!(db.track_count(&all()).unwrap(), 1);
    assert!(db.search("chapter", &all(), 10).unwrap().is_empty());
    assert!(
        db.search("narrator", &all(), 10)
            .unwrap()
            .artists
            .is_empty()
    );
    assert_eq!(
        db.albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
            .unwrap()
            .len(),
        1
    );

    let song = db.find_track(p, "a").unwrap().unwrap().id;
    let favs = LibraryFilter {
        favourites_only: true,
        ..Default::default()
    };
    assert_eq!(db.track_count(&favs).unwrap(), 0);
    db.set_favourite(song, true, 1).unwrap();
    assert_eq!(db.track_count(&favs).unwrap(), 1);
}

#[test]
fn prune_orphans_removes_only_unreferenced_rows() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let mut t = simple(p, "1", "Song", "Old Artist", "Old Album");
    t.genres = vec!["Jazz".into()];
    db.upsert_track(&t).unwrap();
    db.upsert_track(&simple(p, "2", "Other", "Keeper", "Kept"))
        .unwrap();
    // Retag track 1: the old album, artist and genre become orphans.
    let mut t = simple(p, "1", "Song", "New Artist", "New Album");
    t.genres = vec!["Blues".into()];
    db.upsert_track(&t).unwrap();
    assert_eq!(db.prune_orphans().unwrap(), 3);
    assert_eq!(db.prune_orphans().unwrap(), 0);
    assert!(db.search("old", &all(), 10).unwrap().is_empty());
    assert_eq!(db.search("keeper", &all(), 10).unwrap().artists.len(), 1);
    assert!(db.delete_track(p, "2").unwrap());
    assert!(!db.delete_track(p, "2").unwrap());
}

#[test]
fn invalid_input_is_rejected_without_partial_writes() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let good = simple(p, "1", "Fine", "A", "B");
    let bad = TrackInput::new(p, "2", "   ");
    assert!(db.upsert_tracks(&[good, bad]).is_err());
    assert_eq!(db.track_count(&all()).unwrap(), 0, "batch is atomic");
}

// ------------------------------------------------------------------ search

#[test]
fn search_is_prefix_accent_and_case_insensitive_and_safe() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    db.upsert_tracks(&[
        simple(p, "1", "Crazy in Love", "Beyoncé", "Dangerously in Love"),
        simple(p, "2", "Halo", "Beyoncé", "I Am... Sasha Fierce"),
        simple(p, "3", "Hallelujah", "Jeff Buckley", "Grace"),
        simple(p, "4", "Ode \"to\" Joy", "Orchestra", "Classics"),
    ])
    .unwrap();
    let r = db.search("BEYON", &all(), 10).unwrap();
    assert_eq!(r.tracks.len(), 2);
    assert_eq!(r.artists.len(), 1);
    assert_eq!(r.artists[0].name, "Beyoncé");
    assert_eq!(r.artists[0].track_count, 2);

    let r = db.search("hal", &all(), 10).unwrap();
    assert_eq!(r.tracks.len(), 2, "prefix matches Halo and Hallelujah");

    db.upsert_track(&simple(
        p,
        "5",
        "Grace Kelly",
        "Mika",
        "Life in Cartoon Motion",
    ))
    .unwrap();
    let r = db.search("grace", &all(), 10).unwrap();
    assert_eq!(r.tracks.len(), 2);
    assert_eq!(
        r.tracks[0].title, "Grace Kelly",
        "title matches outrank album-only matches"
    );

    let r = db.search("love dangerously", &all(), 10).unwrap();
    assert_eq!(r.tracks.len(), 1, "all tokens must match");
    assert_eq!(r.albums.len(), 1);

    for nasty in ["\"", "ode \"to", "a OR b", "NEAR(x y)", "*", "col:val", "-"] {
        assert!(db.search(nasty, &all(), 10).is_ok(), "{nasty}");
    }
    assert_eq!(db.search("\"to\"", &all(), 10).unwrap().tracks.len(), 1);
    assert!(db.search("", &all(), 10).unwrap().is_empty());
}

// ------------------------------------------------------------------ user data & settings

#[test]
fn play_history_updates_counters() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let id = db
        .upsert_track(&simple(p, "1", "Song", "A", "B"))
        .unwrap()
        .id;
    db.record_play(id, PlayOutcome::Played, 100, 180_000)
        .unwrap();
    db.record_play(id, PlayOutcome::Skipped, 200, 3_000)
        .unwrap();
    db.record_play(id, PlayOutcome::Played, 50, 180_000)
        .unwrap(); // late-arriving older event
    let u = db.track_user(id).unwrap();
    assert_eq!((u.play_count, u.skip_count), (2, 1));
    assert_eq!(
        u.last_played,
        Some(100),
        "last played never moves backwards"
    );
    assert_eq!(u.last_skipped, Some(200));
    let ev = db.play_events(id, 10).unwrap();
    assert_eq!(
        ev.iter().map(|e| e.0).collect::<Vec<_>>(),
        vec![200, 100, 50]
    );

    db.set_resume_point(id, Some(42_000)).unwrap();
    assert_eq!(db.track_user(id).unwrap().resume_ms, Some(42_000));
    assert!(db.set_rating(id, Some(11)).is_err());
    assert!(matches!(
        db.record_play(TrackId(9_999), PlayOutcome::Played, 1, 1),
        Err(LibraryError::NotFound { .. })
    ));
}

#[test]
fn settings_have_typed_defaults_and_validation() {
    let db = Database::open_in_memory().unwrap();
    assert_eq!(db.setting(&settings::QUEUES_RETAINED).unwrap(), 15);
    db.set_setting(&settings::QUEUES_RETAINED, &20).unwrap();
    assert_eq!(db.setting(&settings::QUEUES_RETAINED).unwrap(), 20);
    assert!(matches!(
        db.set_setting(&settings::QUEUES_RETAINED, &0),
        Err(LibraryError::InvalidSetting(_))
    ));
    db.set_setting(&settings::SORT_ARTICLES, &vec!["the".to_owned()])
        .unwrap();
    assert_eq!(db.setting(&settings::SORT_ARTICLES).unwrap(), vec!["the"]);
    db.reset_setting(&settings::QUEUES_RETAINED).unwrap();
    assert_eq!(db.setting(&settings::QUEUES_RETAINED).unwrap(), 15);
}

#[test]
fn sync_state_round_trips() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Subsonic, "Navidrome");
    assert_eq!(db.sync_state(p).unwrap(), Default::default());
    let s = tonearm_library::SyncState {
        last_full_at: Some(5),
        cursor: Some("page-7".into()),
        last_result: Some("ok".into()),
        ..Default::default()
    };
    db.set_sync_state(p, &s).unwrap();
    assert_eq!(db.sync_state(p).unwrap(), s);
}

// ------------------------------------------------------------------ concurrency & scale

#[test]
fn readers_are_not_blocked_by_a_long_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::open(dir.path().join("library.db")).unwrap());
    let p = provider(&db, ProviderKind::Local, "Phone");
    let writer = {
        let db = db.clone();
        std::thread::spawn(move || {
            for batch in 0..20 {
                let tracks: Vec<_> = (0..200)
                    .map(|i| {
                        simple(
                            p,
                            &format!("{batch}-{i}"),
                            &format!("Song {i}"),
                            "Band",
                            &format!("Album {batch}"),
                        )
                    })
                    .collect();
                db.upsert_tracks(&tracks).unwrap();
            }
        })
    };
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let db = db.clone();
            std::thread::spawn(move || {
                let mut last = 0;
                for _ in 0..200 {
                    let n = db.track_count(&LibraryFilter::default()).unwrap();
                    assert!(n >= last, "counts never go backwards");
                    assert_eq!(n % 200, 0, "readers only see whole committed batches");
                    last = n;
                    db.search("song", &LibraryFilter::default(), 5).unwrap();
                }
            })
        })
        .collect();
    writer.join().unwrap();
    for r in readers {
        r.join().unwrap();
    }
    assert_eq!(db.track_count(&LibraryFilter::default()).unwrap(), 4_000);
}

#[test]
fn twenty_thousand_tracks_smoke() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let tracks: Vec<_> = (0..20_000)
        .map(|i| {
            let mut t = simple(
                p,
                &format!("/music/{i}.flac"),
                &format!("Track {i} {}", ["alpha", "beta", "gamma", "delta"][i % 4]),
                &format!("Artist {}", i % 500),
                &format!("Album {}", i % 2_000),
            );
            t.genres = vec![["Rock", "Jazz", "Pop"][i % 3].into()];
            t
        })
        .collect();
    let start = Instant::now();
    for chunk in tracks.chunks(1_000) {
        db.upsert_tracks(chunk).unwrap();
    }
    let ingest = start.elapsed();
    let start = Instant::now();
    let r = db
        .search("gamma art", &LibraryFilter::default(), 50)
        .unwrap();
    let search = start.elapsed();
    let start = Instant::now();
    let page = db
        .albums(
            &LibraryFilter::default(),
            AlbumSort::Artist,
            SortOrder::Asc,
            Page::new(1_000, 50),
        )
        .unwrap();
    let browse = start.elapsed();
    eprintln!("20k ingest {ingest:?}, search {search:?}, album page {browse:?}");
    assert_eq!(r.tracks.len(), 50);
    assert_eq!(page.len(), 50);
    assert_eq!(db.track_count(&LibraryFilter::default()).unwrap(), 20_000);
    // Generous bounds for unoptimised debug builds; budgets are checked in release later.
    assert!(search.as_millis() < 2_000 && browse.as_millis() < 2_000);
}

#[test]
fn home_and_detail_queries() {
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, ProviderKind::Local, "Phone");
    let mk = |rid: &str, artist: &str, album: &str, year: i32, genre: &str| {
        input(
            p,
            T {
                rid,
                title: rid,
                artists: &[artist],
                album: Some((album, &[], Some(year))),
                track_no: Some(1),
                disc_no: None,
                genres: &[genre],
            },
        )
    };
    let ids: Vec<TrackId> = db
        .upsert_tracks(&[
            mk("a1", "Ann", "Later", 2020, "Jazz"),
            mk("a2", "Ann", "Earlier", 2001, "Jazz"),
            mk("b1", "Bob", "Other", 2010, "Rock"),
        ])
        .unwrap()
        .iter()
        .map(|o| o.id)
        .collect();

    let ann = db
        .artists(&all(), SortOrder::Asc, Page::first(10))
        .unwrap()
        .into_iter()
        .find(|a| a.name == "Ann")
        .unwrap();
    let a = db.artist(ann.id).unwrap().unwrap();
    assert_eq!((a.track_count, a.album_count), (2, 2));
    assert_eq!(db.album_count(&all()).unwrap(), 3);
    let albums = db.artist_albums(ann.id).unwrap();
    assert_eq!(
        albums.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
        ["Earlier", "Later"],
        "oldest first"
    );

    let jazz = db
        .genres(&all(), Page::first(10))
        .unwrap()
        .into_iter()
        .find(|g| g.name == "Jazz")
        .unwrap();
    assert_eq!(db.genre_tracks(jazz.id, Page::first(10)).unwrap().len(), 2);

    assert!(db.recently_played_albums(10).unwrap().is_empty());
    assert!(db.most_played_tracks(10).unwrap().is_empty());
    db.record_play(ids[2], PlayOutcome::Played, 100, 1).unwrap();
    db.record_play(ids[0], PlayOutcome::Played, 200, 1).unwrap();
    db.record_play(ids[2], PlayOutcome::Played, 300, 1).unwrap();
    let recent = db.recently_played_albums(10).unwrap();
    assert_eq!(
        recent.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
        ["Other", "Later"]
    );
    let top = db.most_played_tracks(10).unwrap();
    assert_eq!(
        top.iter().map(|t| t.id).collect::<Vec<_>>(),
        [ids[2], ids[0]]
    );
}
