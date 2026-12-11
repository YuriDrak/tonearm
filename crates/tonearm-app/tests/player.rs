//! Player service end to end: a scanned fixture library played through the
//! engine into a capture output. Covers the slice 4 exit criteria: queue
//! playback, navigation, history thresholds, persistence across a restart,
//! skipping unplayable items, repeat and shuffle.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tonearm_app::{
    AppConfig, AppCore, Playback, PlayerCommand, PlayerOptions, PlayerState, Repeat,
};

use tonearm_core::model::{LibraryFilter, Page, SortOrder, Track, TrackSort};
use tonearm_playback::Transitions;
use tonearm_playback::output::{CaptureMode, CaptureOutput};
use tonearm_remote::model::{
    InsertAt, ItemMeta, MediaHint, MediaRef, NamedPosition, NewItem, Origin, SourceRef,
};
use tonearm_testkit::{Tags, track};

const RATE: u32 = 44_100;

struct Fixture {
    _dir: tempfile::TempDir,
    music: PathBuf,
    data: PathBuf,
}

fn fixture(seconds: &[f64]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for (i, s) in seconds.iter().enumerate() {
        let title = format!("Song {i}");
        let mut tags = Tags::basic(&title, "Artist", "Album");
        tags.track = Some(i as u32 + 1);
        track(&music, &format!("album/{:02}.flac", i + 1), *s, &tags);
    }
    let data = dir.path().join("data");
    Fixture {
        music,
        data,
        _dir: dir,
    }
}

fn opts() -> PlayerOptions {
    let mut o = PlayerOptions {
        shuffle_seed: Some(1),
        ..PlayerOptions::default()
    };
    o.engine.transitions = Transitions {
        transport_fade_ms: 0,
        ..Transitions::default()
    };
    o
}

fn open(f: &Fixture, mode: CaptureMode) -> (AppCore, Arc<Mutex<Vec<f32>>>) {
    let out = CaptureOutput::new(RATE, mode);
    let rec = out.recording();
    let core = AppCore::open(
        AppConfig {
            data_dir: f.data.clone(),
            player: opts(),
        },
        Box::new(out),
    )
    .unwrap();
    (core, rec)
}

fn scan(core: &AppCore, f: &Fixture) -> Vec<Track> {
    core.add_music_folder(&f.music).unwrap();
    let report = core.scan(false, &Default::default(), &mut |_| {}).unwrap();
    assert_eq!(report.failed, 0, "{report:?}");
    core.library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 100),
        )
        .unwrap()
}

fn wait(core: &AppCore, what: &str, pred: impl Fn(&PlayerState) -> bool) -> PlayerState {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let s = core.player().snapshot();
        if pred(&s) {
            return s;
        }
        assert!(
            Instant::now() < end,
            "timed out waiting for {what}; state: {s:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_until(what: &str, pred: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !pred() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn current(s: &PlayerState) -> Option<String> {
    s.current.as_ref().map(|c| c.item.meta.title.clone())
}

fn cmd(core: &AppCore, c: PlayerCommand) -> serde_json::Value {
    core.player().command(c).unwrap()
}

#[test]
fn plays_the_whole_queue_gaplessly_and_counts_plays() {
    let f = fixture(&[0.4, 0.3, 0.5]);
    let (core, rec) = open(&f, CaptureMode::Exact);
    let tracks = scan(&core, &f);
    assert_eq!(tracks.len(), 3);
    core.play_tracks(&tracks, 0).unwrap();
    wait(&core, "start", |s| s.playback == Playback::Playing);
    wait(&core, "end of queue", |s| s.playback == Playback::Stopped);

    let frames: usize = [0.4, 0.3, 0.5]
        .iter()
        .map(|s| (44_100.0 * s) as usize)
        .sum();
    wait_until("all audio captured", || {
        rec.lock().unwrap().len() >= frames * 2
    });
    assert_eq!(
        rec.lock().unwrap().len(),
        frames * 2,
        "no gaps, nothing extra"
    );

    for t in &tracks {
        let id = t.id;
        wait_until("history", || {
            core.library().track_user(id).unwrap().play_count == 1
        });
        assert_eq!(core.library().track_user(id).unwrap().skip_count, 0);
    }
    core.shutdown();
}

#[test]
fn navigation_and_transport() {
    let f = fixture(&[8.0, 8.0, 8.0]);
    let (core, _) = open(&f, CaptureMode::Realtime { period: 256 });
    let tracks = scan(&core, &f);
    core.play_tracks(&tracks, 0).unwrap();
    wait(&core, "song 0", |s| {
        current(s).as_deref() == Some("Song 0") && s.playback == Playback::Playing
    });

    cmd(&core, PlayerCommand::Next);
    wait(&core, "song 1", |s| current(s).as_deref() == Some("Song 1"));
    // Early "previous" goes to the previous track.
    cmd(&core, PlayerCommand::Previous);
    wait(&core, "song 0 again", |s| {
        current(s).as_deref() == Some("Song 0")
    });

    // Song 0 was skipped twice after a fraction of a second: counted as skips.
    let t0 = tracks[0].id;
    wait_until("skip counted", || {
        core.library().track_user(t0).unwrap().skip_count >= 1
    });

    let uid2 = core.player().queue_items()[2].uid.clone();
    cmd(&core, PlayerCommand::Jump { uid: uid2 });
    wait(&core, "song 2", |s| current(s).as_deref() == Some("Song 2"));

    cmd(
        &core,
        PlayerCommand::Seek {
            position_ms: Some(5_000),
            delta_ms: None,
        },
    );
    std::thread::sleep(Duration::from_millis(400));
    let p = core.player().position_ms();
    assert!((5_000..6_000).contains(&p), "position after seek: {p}");

    // A late "previous" restarts the track.
    cmd(&core, PlayerCommand::Previous);
    std::thread::sleep(Duration::from_millis(300));
    let s = core.player().snapshot();
    assert_eq!(current(&s).as_deref(), Some("Song 2"));
    assert!(core.player().position_ms() < 1_000);

    cmd(&core, PlayerCommand::Pause);
    let s = wait(&core, "paused", |s| s.playback == Playback::Paused);
    assert_eq!(s.position.rate, 0.0);
    // The position follows what is audible: the faded tail already in the
    // output ring still plays, then it stays put.
    std::thread::sleep(Duration::from_millis(300));
    let a = core.player().position_ms();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(core.player().position_ms(), a, "frozen while paused");

    cmd(&core, PlayerCommand::Toggle);
    wait(&core, "playing", |s| s.playback == Playback::Playing);
    cmd(
        &core,
        PlayerCommand::SetVolume {
            volume: Some(0.5),
            delta: None,
        },
    );
    assert_eq!(core.player().snapshot().volume, 0.5);

    cmd(&core, PlayerCommand::Stop);
    let s = wait(&core, "stopped", |s| s.playback == Playback::Stopped);
    assert_eq!(
        current(&s).as_deref(),
        Some("Song 2"),
        "stop keeps the current item"
    );

    // Next on the last item with repeat off stops.
    cmd(&core, PlayerCommand::Next);
    wait(&core, "stopped at end", |s| s.playback == Playback::Stopped);
    core.shutdown();
}

#[test]
fn queue_and_position_survive_a_restart() {
    let f = fixture(&[5.0, 5.0, 5.0]);
    let saved_pos;
    let uids;
    {
        let (core, _) = open(&f, CaptureMode::Realtime { period: 256 });
        let tracks = scan(&core, &f);
        core.play_tracks(&tracks, 1).unwrap();
        cmd(&core, PlayerCommand::SetRepeat(Repeat::All));
        wait(&core, "song 1", |s| {
            current(s).as_deref() == Some("Song 1") && s.playback == Playback::Playing
        });
        std::thread::sleep(Duration::from_millis(700));
        cmd(&core, PlayerCommand::Pause);
        wait(&core, "paused", |s| s.playback == Playback::Paused);
        saved_pos = core.player().position_ms();
        assert!(saved_pos >= 500, "{saved_pos}");
        uids = core
            .player()
            .queue_items()
            .iter()
            .map(|i| i.uid.clone())
            .collect::<Vec<_>>();
        core.shutdown();
    }
    let (core, _) = open(&f, CaptureMode::Realtime { period: 256 });
    let s = core.player().snapshot();
    assert_eq!(current(&s).as_deref(), Some("Song 1"));
    assert_eq!(s.repeat, Repeat::All);
    assert_eq!(s.playback, Playback::Stopped);
    let restored: Vec<_> = core
        .player()
        .queue_items()
        .iter()
        .map(|i| i.uid.clone())
        .collect();
    assert_eq!(restored, uids);
    assert!(core.player().position_ms().abs_diff(saved_pos) < 50);

    cmd(&core, PlayerCommand::Play);
    wait(&core, "resumed", |s| s.playback == Playback::Playing);
    std::thread::sleep(Duration::from_millis(300));
    let p = core.player().position_ms();
    assert!(
        p >= saved_pos && p < saved_pos + 1_000,
        "resumed at {p}, saved {saved_pos}"
    );

    // New items get fresh uids that do not collide with restored ones.
    let tracks = core
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();
    core.enqueue(&tracks[..1], true).unwrap();
    let items = core.player().queue_items();
    assert_eq!(items.len(), 4);
    assert_eq!(
        items[2].meta.title, "Song 0",
        "play next lands after the current item"
    );
    let mut all: Vec<_> = items.iter().map(|i| i.uid.clone()).collect();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 4);
    core.shutdown();
}

fn external(path: &Path, title: &str) -> NewItem {
    NewItem {
        media: MediaRef {
            source: SourceRef {
                kind: "local".into(),
                server: "ffffffffffffffff".into(),
            },
            id: path.to_string_lossy().into_owned(),
            hint: MediaHint {
                path: Some(path.to_string_lossy().into_owned()),
                ..Default::default()
            },
        },
        meta: ItemMeta {
            title: title.into(),
            ..Default::default()
        },
        origin: Origin::User,
    }
}

#[test]
fn unplayable_items_are_skipped() {
    let f = fixture(&[0.3]);
    let (core, rec) = open(&f, CaptureMode::Exact);
    let tracks = scan(&core, &f);
    let garbage = f.data.join("garbage.flac");
    std::fs::write(&garbage, b"not audio").unwrap();
    let mut items = vec![
        external(&f.data.join("missing.flac"), "missing"),
        external(&garbage, "garbage"),
    ];
    items.extend(core.items_for(&tracks).unwrap());

    let r = cmd(
        &core,
        PlayerCommand::QueueReplace {
            items,
            start_index: 0,
            position_ms: 0,
            play: true,
        },
    );
    assert_eq!(r["unresolved"].as_array().unwrap().len(), 1, "{r}");
    wait(&core, "song 0", |s| current(s).as_deref() == Some("Song 0"));
    wait(&core, "end", |s| s.playback == Playback::Stopped);
    let frames = (44_100.0 * 0.3) as usize;
    wait_until("audio", || rec.lock().unwrap().len() >= frames * 2);
    assert_eq!(rec.lock().unwrap().len(), frames * 2);
    core.shutdown();
}

#[test]
fn repeat_one_and_all() {
    let f = fixture(&[0.2, 0.25]);
    let (core, rec) = open(&f, CaptureMode::Exact);
    let tracks = scan(&core, &f);
    let (a, b) = ((44_100.0 * 0.2) as usize, (44_100.0 * 0.25) as usize);

    cmd(&core, PlayerCommand::SetRepeat(Repeat::One));
    core.play_tracks(&tracks[..1], 0).unwrap();
    wait_until("three loops", || rec.lock().unwrap().len() >= 3 * a * 2);
    assert_eq!(
        current(&core.player().snapshot()).as_deref(),
        Some("Song 0")
    );
    cmd(&core, PlayerCommand::Stop);

    cmd(&core, PlayerCommand::SetRepeat(Repeat::All));
    rec.lock().unwrap().clear();
    core.play_tracks(&tracks, 0).unwrap();
    wait_until("two rounds", || {
        rec.lock().unwrap().len() >= 2 * (a + b) * 2
    });
    assert_eq!(core.player().snapshot().playback, Playback::Playing);
    cmd(&core, PlayerCommand::Stop);
    core.shutdown();
}

#[test]
fn shuffle_and_queue_edits_through_the_player() {
    let f = fixture(&[3.0, 3.0, 3.0, 3.0, 3.0, 3.0]);
    let (core, _) = open(&f, CaptureMode::Realtime { period: 256 });
    let tracks = scan(&core, &f);
    core.play_tracks(&tracks, 2).unwrap();
    wait(&core, "song 2", |s| current(s).as_deref() == Some("Song 2"));
    let original: Vec<String> = core
        .player()
        .queue_items()
        .iter()
        .map(|i| i.meta.title.clone())
        .collect();

    cmd(&core, PlayerCommand::SetShuffle(true));
    let s = core.player().snapshot();
    assert!(s.shuffle);
    assert_eq!(s.current.as_ref().unwrap().index, 0);
    assert_eq!(
        current(&s).as_deref(),
        Some("Song 2"),
        "shuffling does not interrupt the track"
    );
    let shuffled: Vec<String> = core
        .player()
        .queue_items()
        .iter()
        .map(|i| i.meta.title.clone())
        .collect();
    assert_ne!(shuffled, original);

    cmd(&core, PlayerCommand::SetShuffle(false));
    let back: Vec<String> = core
        .player()
        .queue_items()
        .iter()
        .map(|i| i.meta.title.clone())
        .collect();
    assert_eq!(back, original);
    assert_eq!(core.player().snapshot().current.unwrap().index, 2);

    // Optimistic concurrency.
    let v = core.player().snapshot().queue.version;
    let err = core
        .player()
        .command(PlayerCommand::QueueClear {
            if_version: Some(v + 1),
        })
        .unwrap_err();
    assert_eq!(err.version, Some(v));

    // Removing the playing item moves on to the next one.
    let uid = core.player().queue_items()[2].uid.clone();
    cmd(
        &core,
        PlayerCommand::QueueRemove {
            uids: vec![uid],
            if_version: Some(v),
        },
    );
    wait(&core, "song 3", |s| {
        current(s).as_deref() == Some("Song 3") && s.playback == Playback::Playing
    });

    // Moving and inserting keep the current item.
    let first = core.player().queue_items()[0].uid.clone();
    cmd(
        &core,
        PlayerCommand::QueueMove {
            uid: first,
            to: 4,
            if_version: None,
        },
    );
    cmd(
        &core,
        PlayerCommand::QueueInsert {
            at: InsertAt::Named(NamedPosition::End),
            items: core.items_for(&tracks[..1]).unwrap(),
            if_version: None,
        },
    );
    let s = core.player().snapshot();
    assert_eq!(current(&s).as_deref(), Some("Song 3"));
    assert_eq!(s.queue.length, 6);

    cmd(&core, PlayerCommand::QueueClear { if_version: None });
    let s = wait(&core, "cleared", |s| s.playback == Playback::Stopped);
    assert!(s.current.is_none());
    assert!(core.player().command(PlayerCommand::Play).is_err());
    core.shutdown();
}

/// The position anchor (MPRIS Rate, remote `PlayerState.position`) advances
/// at the playback speed; it used to stay at 1.0 whatever the speed.
#[test]
fn position_anchor_follows_the_playback_speed() {
    let f = fixture(&[3.0]);
    let (core, _) = open(&f, CaptureMode::Realtime { period: 512 });
    let tracks = scan(&core, &f);
    core.play_tracks(&tracks, 0).unwrap();
    wait(&core, "playing", |s| s.playback == Playback::Playing);
    assert_eq!(core.player().snapshot().position.rate, 1.0);
    let v = core.player().snapshot().version;
    core.player().set_tempo(1.5, 0.0);
    let s = wait(&core, "re-anchored", |s| s.version > v);
    assert_eq!(s.speed, 1.5);
    assert_eq!(s.position.rate, 1.5);
    core.shutdown();
}

/// Two skips in quick succession (two threads, a double tap, a remote
/// controller): the player ends two items on. The first skip's item starts
/// in the engine after the second skip was issued; its late "started" event
/// used to move the queue back to it (seen as a flaky remote test).
#[test]
fn rapid_skips_land_on_the_last_one() {
    let f = fixture(&[8.0, 8.0, 8.0, 8.0, 8.0, 8.0]);
    let (core, _) = open(&f, CaptureMode::Realtime { period: 256 });
    let tracks = scan(&core, &f);
    for round in 0..15 {
        core.play_tracks(&tracks, 0).unwrap();
        wait(&core, "song 0", |s| {
            current(s).as_deref() == Some("Song 0") && s.playback == Playback::Playing
        });
        cmd(&core, PlayerCommand::Next);
        // A network hop between the two (0-70 ms).
        std::thread::sleep(Duration::from_millis(round * 5));
        cmd(&core, PlayerCommand::Next);
        std::thread::sleep(Duration::from_millis(300));
        let s = core.player().snapshot();
        assert_eq!(
            current(&s).as_deref(),
            Some("Song 2"),
            "round {round} ({} ms apart)",
            round * 5
        );
    }
    core.shutdown();
}
