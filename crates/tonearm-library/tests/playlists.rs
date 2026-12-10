//! Playlists: CRUD, ordering, entries outside the library, cascade rules.

use tonearm_core::model::{MediaKind, NewProvider, ProviderFlags, ProviderKind, TrackInput};
use tonearm_library::{Database, EntryInput};

fn db_with_tracks(n: usize) -> (Database, Vec<tonearm_core::TrackId>) {
    let db = Database::open_in_memory().unwrap();
    let p = db
        .create_provider(&NewProvider {
            kind: ProviderKind::Local,
            name: "Local".into(),
            config: serde_json::json!({}),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })
        .unwrap();
    let lib = db
        .upsert_library(p.id, "/m", "m", MediaKind::Music)
        .unwrap();
    let ids = (0..n)
        .map(|i| {
            let path = format!("/m/{i}.flac");
            let mut t = TrackInput::new(p.id, &path, format!("Song {i}"));
            t.library_id = Some(lib.id);
            t.path = Some(path);
            t.duration_ms = Some(1_000 * (i as u64 + 1));
            db.upsert_track(&t).unwrap().id
        })
        .collect();
    (db, ids)
}

fn titles(db: &Database, id: i64) -> Vec<String> {
    db.playlist_entries(id)
        .unwrap()
        .iter()
        .map(|e| e.display_title())
        .collect()
}

#[test]
fn create_fill_reorder_and_delete() {
    let (db, t) = db_with_tracks(4);
    assert!(db.create_playlist("  ", 1).is_err());
    let id = db.create_playlist("Road trip", 1).unwrap();
    db.append_to_playlist(id, &[t[0].into(), t[1].into()], 2)
        .unwrap();
    db.append_to_playlist(
        id,
        &[EntryInput {
            path: Some("/elsewhere/Outside.mp3".into()),
            title: Some("Outside".into()),
            duration_ms: Some(500),
            ..Default::default()
        }],
        3,
    )
    .unwrap();
    db.append_to_playlist(id, &[t[2].into()], 4).unwrap();
    assert_eq!(titles(&db, id), ["Song 0", "Song 1", "Outside", "Song 2"]);

    let p = db.playlist(id).unwrap();
    assert_eq!(
        (p.name.as_str(), p.entries, p.duration_ms),
        ("Road trip", 4, 1_000 + 2_000 + 500 + 3_000)
    );
    assert_eq!(p.updated_at, 4);

    db.move_in_playlist(id, 3, 0, 5).unwrap();
    assert_eq!(titles(&db, id), ["Song 2", "Song 0", "Song 1", "Outside"]);
    db.remove_from_playlist(id, &[1, 3], 6).unwrap();
    assert_eq!(titles(&db, id), ["Song 2", "Song 1"]);
    let positions: Vec<u32> = db
        .playlist_entries(id)
        .unwrap()
        .iter()
        .map(|e| e.position)
        .collect();
    assert_eq!(positions, [0, 1], "positions are renumbered");

    db.set_playlist_entries(id, &[t[3].into(), t[3].into()], 7)
        .unwrap();
    assert_eq!(
        titles(&db, id),
        ["Song 3", "Song 3"],
        "duplicates are allowed"
    );

    db.rename_playlist(id, "Trip", 8).unwrap();
    let b = db.create_playlist("another", 9).unwrap();
    let names: Vec<String> = db
        .playlists()
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(
        names,
        ["another", "Trip"],
        "sorted by name, case-insensitive"
    );

    assert!(db.delete_playlist(b).unwrap());
    assert!(db.playlist_entries(b).is_err());
}

#[test]
fn a_deleted_track_leaves_an_entry_without_track() {
    let (db, t) = db_with_tracks(2);
    let id = db.create_playlist("P", 1).unwrap();
    db.append_to_playlist(
        id,
        &[EntryInput {
            track: Some(t[1]),
            path: Some("/m/1.flac".into()),
            ..Default::default()
        }],
        2,
    )
    .unwrap();
    let pid = db.get_track(t[1]).unwrap().provider_id;
    assert!(db.delete_track(pid, "/m/1.flac").unwrap());
    let e = &db.playlist_entries(id).unwrap()[0];
    assert!(e.track.is_none());
    assert_eq!(e.path.as_deref(), Some("/m/1.flac"));
    assert_eq!(e.display_title(), "1");
    // An unknown track id is stored as "no track".
    db.append_to_playlist(id, &[tonearm_core::TrackId(9_999).into()], 3)
        .unwrap();
    assert!(db.playlist_entries(id).unwrap()[1].track.is_none());
}
