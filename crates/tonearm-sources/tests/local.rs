//! Slice 2 exit tests: scanning generated libraries end to end.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tonearm_core::model::*;
use tonearm_core::{ProviderId, settings};
use tonearm_library::Database;
use tonearm_sources::local::{LocalConfig, LocalRoot, Phase, SyncMode, SyncReport, sync};
use tonearm_testkit::{Tags, tag_file, touch_later, track};

fn provider(db: &Database, cfg: &LocalConfig) -> ProviderId {
    db.create_provider(&NewProvider {
        kind: ProviderKind::Local,
        name: "Music".into(),
        config: serde_json::to_value(cfg).unwrap(),
        secret_ref: None,
        flags: ProviderFlags::default(),
    })
    .unwrap()
    .id
}

fn config(roots: &[&Path]) -> LocalConfig {
    LocalConfig {
        roots: roots
            .iter()
            .map(|p| LocalRoot {
                path: p.to_path_buf(),
                media_kind: MediaKind::Music,
            })
            .collect(),
        ..Default::default()
    }
}

fn run(db: &Database, p: ProviderId, mode: SyncMode) -> SyncReport {
    let cancel = AtomicBool::new(false);
    sync(db, p, mode, &cancel, &mut |_| {}).unwrap()
}

fn set_config(db: &Database, p: ProviderId, cfg: &LocalConfig) {
    let mut prov = db.get_provider(p).unwrap();
    prov.config = serde_json::to_value(cfg).unwrap();
    db.update_provider(&prov).unwrap();
}

fn all() -> LibraryFilter {
    LibraryFilter::default()
}

/// A small library: two albums, a compilation, an untagged file, junk files.
fn library(root: &Path) -> Vec<PathBuf> {
    let mut t1 = Tags::basic("Come Together", "The Beatles", "Abbey Road");
    t1.track = Some(1);
    t1.year = Some(1969);
    t1.genres = vec!["Rock; Pop".into()];
    t1.composers = vec!["John Lennon".into()];
    t1.rg_track_gain = Some("-7.25 dB".into());
    t1.rg_track_peak = Some("0.98".into());
    let mut t2 = Tags::basic("Something", "The Beatles", "Abbey Road");
    t2.track = Some(2);
    t2.year = Some(1969);
    let mut t3 = Tags::basic("Hey", "Pixies", "Doolittle");
    t3.track = Some(5);
    t3.date = Some("1989-04-17".into());
    t3.r128_track_gain = Some("-1280".into());
    let mut c1 = Tags::basic("Song A", "Artist A", "Hits");
    c1.album_artists = vec!["Various Artists".into()];
    c1.compilation = true;
    c1.explicit = true; // ID3v2 (WAV); Vorbis explicit keys are a known gap
    let mut c2 = Tags::basic("Song B", "Artist B; Artist C", "Hits");
    c2.album_artists = vec!["Various Artists".into()];
    c2.compilation = true;
    let paths = vec![
        track(root, "Beatles/Abbey Road/01.flac", 1.0, &t1),
        track(root, "Beatles/Abbey Road/02.flac", 1.0, &t2),
        track(root, "Pixies/Doolittle/05 Hey.flac", 1.0, &t3),
        track(root, "Comp/a.wav", 1.0, &c1),
        track(root, "Comp/b.flac", 1.0, &c2),
        track(root, "Loose/My_Untagged_Song.flac", 1.0, &Tags::default()),
    ];
    std::fs::write(root.join("Beatles/Abbey Road/cover.jpg"), b"not audio").unwrap();
    std::fs::write(root.join("notes.txt"), b"x").unwrap();
    paths
}

#[test]
fn first_scan_maps_tags_and_groups_albums() {
    let dir = tempfile::tempdir().unwrap();
    let paths = library(dir.path());
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[dir.path()]));
    let mut phases = Vec::new();
    let cancel = AtomicBool::new(false);
    let r = sync(&db, p, SyncMode::Differential, &cancel, &mut |pr| {
        phases.push(pr.phase)
    })
    .unwrap();
    assert_eq!(
        (r.files_found, r.added, r.failed, r.result()),
        (6, 6, 0, "ok"),
        "{r:?}"
    );
    assert_eq!(phases.last(), Some(&Phase::Finished));

    let t = db
        .find_track(p, &paths[0].to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(t.title, "Come Together");
    assert_eq!(t.track_no, Some(1));
    assert_eq!(t.year, Some(1969));
    assert_eq!(t.artist_display, "The Beatles");
    assert_eq!(t.format.sample_rate, Some(44_100));
    assert_eq!(t.format.codec.as_deref(), Some("flac"));
    assert!((990..=1_010).contains(&t.duration_ms.unwrap()));
    assert_eq!(t.replay_gain.track_gain_db, Some(-7.25));
    assert_eq!(t.replay_gain.track_peak, Some(0.98));
    assert!(t.library_id.is_some());

    let hey = db
        .find_track(p, &paths[2].to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(hey.year, Some(1989), "year from full date tag");
    assert_eq!(
        hey.replay_gain.track_gain_db,
        Some(0.0),
        "R128 converted to the −18 LUFS reference"
    );
    let wav = db
        .find_track(p, &paths[3].to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(wav.format.container.as_deref(), Some("wav"));
    assert_eq!(wav.title, "Song A", "ID3v2 tags in WAV are read");

    let untagged = db
        .find_track(p, &paths[5].to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(
        untagged.title, "My Untagged Song",
        "title falls back to the file name"
    );

    let albums = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
        .unwrap();
    let titles: Vec<_> = albums
        .iter()
        .map(|a| (a.title.as_str(), a.track_count))
        .collect();
    assert_eq!(titles, [("Abbey Road", 2), ("Doolittle", 1), ("Hits", 2)]);
    let hits = albums.iter().find(|a| a.title == "Hits").unwrap();
    assert!(hits.compilation);
    assert_eq!(hits.artist_display, "Various Artists");

    let b = db
        .find_track(p, &paths[4].to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(
        b.artist_display, "Artist B, Artist C",
        "artist separator splits"
    );
    assert!(!b.explicit);
    assert!(
        db.find_track(p, &paths[3].to_string_lossy())
            .unwrap()
            .unwrap()
            .explicit
    );

    let genres: Vec<_> = db
        .genres(&all(), Page::first(10))
        .unwrap()
        .into_iter()
        .map(|g| g.name)
        .collect();
    assert_eq!(genres, ["Pop", "Rock"]);
    let r = db.search("lennon", &all(), 10).unwrap();
    assert_eq!(r.artists.len(), 1, "composers are indexed as artists");
    let state = db.sync_state(p).unwrap();
    assert_eq!(state.last_result.as_deref(), Some("ok"));
    assert!(state.last_diff_at.is_some());
}

#[test]
fn rescans_read_only_changed_files_and_keep_user_data() {
    let dir = tempfile::tempdir().unwrap();
    let paths = library(dir.path());
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[dir.path()]));
    run(&db, p, SyncMode::Differential);

    let r = run(&db, p, SyncMode::Differential);
    assert_eq!(
        (r.unchanged, r.added, r.updated, r.removed),
        (6, 0, 0, 0),
        "{r:?}"
    );

    let rid = paths[1].to_string_lossy().into_owned();
    let before = db.find_track(p, &rid).unwrap().unwrap();
    db.set_rating(before.id, Some(9)).unwrap();
    let mut t = Tags::basic("Something (2019 Mix)", "The Beatles", "Abbey Road");
    t.track = Some(2);
    tag_file(&paths[1], &t).unwrap();
    touch_later(&paths[1], 5).unwrap();

    let r = run(&db, p, SyncMode::Differential);
    assert_eq!(
        (r.unchanged, r.updated),
        (4, 2),
        "the changed file's folder is re-read: {r:?}"
    );
    let after = db.find_track(p, &rid).unwrap().unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(after.title, "Something (2019 Mix)");
    assert_eq!(after.date_added, before.date_added, "stable date added");
    assert_eq!(db.track_user(after.id).unwrap().rating, Some(9));

    let r = run(&db, p, SyncMode::Full);
    assert_eq!(
        (r.unchanged, r.updated),
        (0, 6),
        "full sync re-reads everything"
    );
    assert!(db.sync_state(p).unwrap().last_full_at.is_some());

    db.clear_fingerprints(p).unwrap();
    assert_eq!(
        run(&db, p, SyncMode::Differential).updated,
        6,
        "cleared tag cache forces re-read"
    );
}

#[test]
fn deleted_files_are_removed_and_orphans_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let paths = library(dir.path());
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[dir.path()]));
    run(&db, p, SyncMode::Differential);
    std::fs::remove_file(&paths[2]).unwrap();
    let r = run(&db, p, SyncMode::Differential);
    assert_eq!(r.removed, 1);
    assert!(
        r.pruned >= 2,
        "album Doolittle and artist Pixies pruned: {r:?}"
    );
    assert!(db.search("pixies", &all(), 10).unwrap().is_empty());

    db.set_setting(&settings::PRUNE_EMPTY_AFTER_SYNC, &false)
        .unwrap();
    std::fs::remove_file(&paths[5]).unwrap();
    assert_eq!(run(&db, p, SyncMode::Differential).pruned, 0);
}

#[test]
fn unavailable_root_keeps_its_tracks() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    track(a.path(), "x.flac", 1.0, &Tags::basic("X", "A", "Al"));
    track(b.path(), "y.flac", 1.0, &Tags::basic("Y", "B", "Bl"));
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[a.path(), b.path()]));
    run(&db, p, SyncMode::Differential);
    assert_eq!(db.track_count(&all()).unwrap(), 2);

    // Simulate an unplugged drive: the root directory disappears.
    let b_path = b.path().to_path_buf();
    drop(b);
    let r = run(&db, p, SyncMode::Full);
    assert_eq!(r.unavailable_roots, vec![b_path]);
    assert_eq!(r.removed, 0);
    assert_eq!(r.result(), "partial");
    assert_eq!(
        db.track_count(&all()).unwrap(),
        2,
        "tracks of the missing drive are kept"
    );

    // Removing the root from the configuration does drop its tracks.
    set_config(&db, p, &config(&[a.path()]));
    assert_eq!(run(&db, p, SyncMode::Differential).removed, 1);
}

#[test]
fn exclusions_minimum_duration_and_media_kind() {
    let dir = tempfile::tempdir().unwrap();
    library(dir.path());
    let books = tempfile::tempdir().unwrap();
    track(
        books.path(),
        "Novel/ch1.flac",
        3.0,
        &Tags::basic("Chapter 1", "Narrator", "Novel"),
    );
    let db = Database::open_in_memory().unwrap();
    let mut cfg = config(&[dir.path()]);
    cfg.roots.push(LocalRoot {
        path: books.path().to_path_buf(),
        media_kind: MediaKind::Audiobook,
    });
    let p = provider(&db, &cfg);
    run(&db, p, SyncMode::Differential);
    let only_books = LibraryFilter {
        media_kind: Some(MediaKind::Audiobook),
        ..Default::default()
    };
    assert_eq!(db.track_count(&only_books).unwrap(), 1);

    cfg.exclude = vec![dir.path().join("Comp")];
    cfg.min_duration_ms = Some(2_000);
    set_config(&db, p, &cfg);
    let r = run(&db, p, SyncMode::Full);
    assert_eq!(r.skipped_short, 4, "{r:?}");
    assert_eq!(r.removed, 6, "2 excluded + 4 now too short");
    assert_eq!(db.track_count(&all()).unwrap(), 1);
}

#[test]
fn unreadable_files_are_reported_without_stopping_the_scan() {
    let dir = tempfile::tempdir().unwrap();
    library(dir.path());
    std::fs::write(dir.path().join("broken.flac"), b"fLaC but not really").unwrap();
    std::fs::write(dir.path().join("random.mp3"), vec![0x42u8; 4096]).unwrap();
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[dir.path()]));
    let r = run(&db, p, SyncMode::Differential);
    assert_eq!((r.added, r.failed, r.result()), (6, 2, "partial"), "{r:?}");
    assert_eq!(r.errors.len(), 2);
    assert!(
        db.sync_state(p)
            .unwrap()
            .last_message
            .unwrap()
            .contains("2 failed")
    );
}

#[test]
fn cancelled_scan_keeps_progress_and_never_deletes() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..450 {
        track(
            dir.path(),
            &format!("many/{:02}/{i:03}.flac", i / 25),
            0.1,
            &Tags::basic(&format!("T{i}"), "A", "Al"),
        );
    }
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[dir.path()]));
    let cancel = AtomicBool::new(false);
    let r = sync(&db, p, SyncMode::Differential, &cancel, &mut |pr| {
        if pr.phase == Phase::Reading && pr.files_processed > 250 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert!(r.cancelled);
    let done = db.track_count(&all()).unwrap();
    assert!(
        (200..450).contains(&(done as usize)),
        "committed batches survive: {done}"
    );
    assert_eq!(
        db.sync_state(p).unwrap().last_result.as_deref(),
        Some("cancelled")
    );

    let r = run(&db, p, SyncMode::Differential);
    assert_eq!(
        r.unchanged as u64, done,
        "resumes without re-reading committed files"
    );
    assert_eq!(db.track_count(&all()).unwrap(), 450);
}

#[test]
fn tag_options_change_interpretation() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Tags::basic("Intro", "Band", "Greatest Hits");
    a.year = Some(2001);
    a.date = Some("1999-01-01".into());
    a.release_mbid = Some("11111111-1111-1111-1111-111111111111".into());
    let mut b = a.clone();
    b.title = Some("Outro".into());
    b.release_mbid = Some("22222222-2222-2222-2222-222222222222".into());
    track(dir.path(), "x/1.flac", 0.5, &a);
    track(dir.path(), "x/2.flac", 0.5, &b);

    let db = Database::open_in_memory().unwrap();
    let mut cfg = config(&[dir.path()]);
    let p = provider(&db, &cfg);
    run(&db, p, SyncMode::Full);
    let albums = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
        .unwrap();
    assert_eq!(albums.len(), 2, "different release MBIDs split by default");
    assert_eq!(albums[0].year, Some(1999), "date tag preferred by default");

    cfg.tags.ignore_mbids = true;
    cfg.tags.prefer_year_tag = true;
    set_config(&db, p, &cfg);
    run(&db, p, SyncMode::Full);
    db.prune_orphans().unwrap();
    let albums = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
        .unwrap();
    assert_eq!(albums.len(), 1, "merged when MBIDs are ignored");
    assert_eq!(albums[0].year, Some(2001));

    cfg.tags.split_albums_by.folder = true;
    set_config(&db, p, &cfg);
    std::fs::create_dir_all(dir.path().join("y")).unwrap();
    std::fs::rename(dir.path().join("x/2.flac"), dir.path().join("y/2.flac")).unwrap();
    run(&db, p, SyncMode::Full);
    let n = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
        .unwrap()
        .len();
    assert_eq!(n, 2, "split by folder");
}

#[test]
fn folders_without_album_artist_tags_stay_one_album() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // A soundtrack tagged only with track artists.
    for (i, artist) in ["Composer A", "Composer B", "Composer A", "Composer C & D"]
        .iter()
        .enumerate()
    {
        let mut t = Tags::basic(&format!("Cue {i}"), artist, "Game OST");
        t.track = Some(i as u32 + 1);
        track(root, &format!("OST/{i:02}.flac"), 0.2, &t);
    }
    // One artist plus guests on one track; no album-artist tags either.
    let mut a = Tags::basic("One", "Solo", "Solo Album");
    a.track = Some(1);
    track(root, "Solo/01.flac", 0.2, &a);
    let mut b = Tags::basic("Two", "Solo; Guest", "Solo Album");
    b.track = Some(2);
    track(root, "Solo/02.flac", 0.2, &b);
    // Only one track carries the album artist.
    let mut c = Tags::basic("Tagged", "Band", "Partial");
    c.album_artists = vec!["Band".into()];
    track(root, "Partial/01.flac", 0.2, &c);
    track(
        root,
        "Partial/02.flac",
        0.2,
        &Tags::basic("Untagged", "Band feat. X", "Partial"),
    );

    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[root]));
    run(&db, p, SyncMode::Differential);
    let albums = db
        .albums(&all(), AlbumSort::Title, SortOrder::Asc, Page::first(10))
        .unwrap();
    let summary: Vec<(String, String, bool)> = albums
        .iter()
        .map(|a| (a.title.clone(), a.artist_display.clone(), a.compilation))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Game OST".into(), "Various Artists".into(), true),
            ("Partial".into(), "Band".into(), false),
            ("Solo Album".into(), "Solo".into(), false),
        ]
    );
}

#[test]
fn older_libraries_are_rescanned_once() {
    let dir = tempfile::tempdir().unwrap();
    library(dir.path());
    let db = Database::open_in_memory().unwrap();
    let p = provider(&db, &config(&[dir.path()]));
    run(&db, p, SyncMode::Differential);
    // A library written by the previous scanner has no revision.
    let mut state = db.sync_state(p).unwrap();
    state.cursor = None;
    db.set_sync_state(p, &state).unwrap();
    assert_eq!(run(&db, p, SyncMode::Differential).updated, 6);
    assert_eq!(run(&db, p, SyncMode::Differential).unchanged, 6);
}

#[test]
fn refuses_non_local_providers() {
    let db = Database::open_in_memory().unwrap();
    let p = db
        .create_provider(&NewProvider {
            kind: ProviderKind::Plex,
            name: "Plex".into(),
            config: serde_json::json!({}),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })
        .unwrap()
        .id;
    let cancel = AtomicBool::new(false);
    assert!(sync(&db, p, SyncMode::Differential, &cancel, &mut |_| {}).is_err());
}
