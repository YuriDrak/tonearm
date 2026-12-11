//! Remote control between two app instances and a hub, all in-process on
//! localhost with silent outputs: pairing, registry, direct and relayed
//! control, and moving playback both ways.

use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::remote::{RemoteConfig, RemoteService};
use tonearm_app::{AppConfig, AppCore, Playback, PlayerCommand, PlayerOptions};
use tonearm_core::model::{LibraryFilter, Page, SortOrder, TrackSort};
use tonearm_playback::output::NullOutput;
use tonearm_remote::Identity;
use tonearm_remote::hub::{HubBackend, NoPlayer};
use tonearm_remote::model::{DeviceKind, Role};
use tonearm_remote::relay::RelayTable;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::trust::MemoryPeerStore;
use tonearm_testkit::{Tags, track};

fn wait(what: &str, f: impl Fn() -> bool) {
    // Generous: CI runs these beside CPU-heavy DSP tests.
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn app(dir: &std::path::Path, name: &str) -> (AppCore, RemoteService) {
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.join(name),
            player: PlayerOptions::default(),
        },
        Box::new(NullOutput::new(44_100)),
    )
    .unwrap();
    let remote = RemoteService::start(
        core.player().clone(),
        &dir.join(name),
        Some(RemoteConfig {
            name: name.into(),
            kind: DeviceKind::Desktop,
            port: 0,
            discovery: false,
            hub: None,
        }),
    )
    .unwrap();
    (core, remote)
}

fn title(s: &tonearm_app::PlayerState) -> Option<String> {
    s.current.as_ref().map(|c| c.item.meta.title.clone())
}

#[test]
fn pair_control_and_move_playback() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for i in 0..3 {
        track(
            &music,
            &format!("{i}.flac"),
            20.0,
            &Tags::basic(&format!("Song {i}"), "Artist", "Album"),
        );
    }

    // The hub, on its own runtime.
    let hub_rt = tokio::runtime::Runtime::new().unwrap();
    let relays = RelayTable::new();
    let hub_store = Arc::new(MemoryPeerStore::new());
    let hub_server = hub_rt.block_on(async {
        let backend = HubBackend::new(NoPlayer::new(), hub_store.clone(), relays.clone());
        let mut cfg = ServerConfig::new(Identity::generate(), "Hub");
        cfg.bind = "127.0.0.1:0".parse().unwrap();
        cfg.roles = vec![Role::Hub];
        cfg.relay = Some(relays);
        PlayerServer::start(cfg, backend, hub_store).await.unwrap()
    });
    let hub_addr = hub_server.local_addr().to_string();

    let (a, ra) = app(dir.path(), "Desk");
    let (b, rb) = app(dir.path(), "Kitchen");
    a.add_music_folder(&music).unwrap();
    a.scan(false, &Default::default(), &mut |_| {}).unwrap();

    // Both pair with the hub; the desk pairs once with the kitchen.
    for r in [&ra, &rb] {
        hub_server.open_pairing_window_with_code("111111", Duration::from_secs(60));
        let d = r.pair(&hub_addr, "111111").unwrap();
        assert!(d.is_hub);
        assert_eq!(r.config().hub.as_deref(), Some(hub_addr.as_str()));
    }
    let code = rb.open_pairing();
    let kitchen = ra.pair(&format!("127.0.0.1:{}", rb.port()), &code).unwrap();
    assert!(!kitchen.is_hub);
    let kid = kitchen.id.clone().unwrap();

    // The registry shows the kitchen online through the hub.
    wait("hub registry", || {
        ra.hub_connected()
            && ra
                .devices()
                .iter()
                .any(|d| d.id.as_ref() == Some(&kid) && d.online && d.paired)
    });

    // Direct control.
    let k = ra.control(&kid).unwrap();
    assert!(k.state().is_some());
    let tracks = a
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();

    // Desk plays, then moves playback to the kitchen.
    a.play_tracks(&tracks, 1).unwrap();
    wait("desk playing", || {
        a.player().snapshot().playback == Playback::Playing
    });
    std::thread::sleep(Duration::from_millis(600));
    ra.play_there(&k).unwrap();
    wait("kitchen playing song 1", || {
        let s = b.player().snapshot();
        s.playback == Playback::Playing && title(&s).as_deref() == Some("Song 1")
    });
    assert_eq!(b.player().queue_items().len(), 3);
    assert!(b.player().position_ms() >= 400, "position carried over");
    wait("desk paused", || {
        a.player().snapshot().playback == Playback::Paused
    });
    wait("mirror follows", || {
        k.state().is_some_and(|s| s.playback == Playback::Playing)
    });

    // Relayed control works too.
    drop(k);
    let via = ra.control_via_hub(&kid).unwrap();
    via.command(PlayerCommand::Next).unwrap();
    wait("kitchen on song 2", || {
        title(&b.player().snapshot()).as_deref() == Some("Song 2")
    });
    wait("relayed mirror", || {
        via.state().as_ref().and_then(title).as_deref() == Some("Song 2")
    });

    // And back to the desk.
    ra.play_here(&via).unwrap();
    wait("desk on song 2", || {
        let s = a.player().snapshot();
        s.playback == Playback::Playing && title(&s).as_deref() == Some("Song 2")
    });
    wait("kitchen paused", || {
        b.player().snapshot().playback == Playback::Paused
    });

    drop(via);
    ra.shutdown();
    rb.shutdown();
    a.shutdown();
    b.shutdown();
    hub_rt.block_on(hub_server.shutdown());
}

/// The queue belongs to the device that plays it: a controller seeks and
/// skips on the other device, sees that device's state, and its own queue
/// and playback stay as they were.
#[test]
fn remote_seek_and_skip_leave_the_controllers_queue_alone() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for i in 0..4 {
        track(
            &music,
            &format!("{i}.flac"),
            30.0,
            &Tags::basic(&format!("Song {i}"), "Artist", "Album"),
        );
    }
    let (pc, rpc) = app(dir.path(), "Computer");
    let (phone, rphone) = app(dir.path(), "Phone");
    for c in [&pc, &phone] {
        c.add_music_folder(&music).unwrap();
        c.scan(false, &Default::default(), &mut |_| {}).unwrap();
    }
    let all = |c: &AppCore| {
        c.library()
            .tracks(
                &LibraryFilter::default(),
                TrackSort::Title,
                SortOrder::Asc,
                Page::new(0, 10),
            )
            .unwrap()
    };
    // Each device has its own queue: the computer plays from song 0, the
    // phone has songs 2-3 paused at song 3.
    pc.play_tracks(&all(&pc), 0).unwrap();
    phone.play_tracks(&all(&phone)[2..], 1).unwrap();
    phone.player().command(PlayerCommand::Pause).unwrap();
    wait("computer playing", || {
        pc.player().snapshot().playback == Playback::Playing
    });
    let phone_queue = phone.player().queue_items();
    let phone_state = phone.player().snapshot();

    let code = rpc.open_pairing();
    let d = rphone
        .pair(&format!("127.0.0.1:{}", rpc.port()), &code)
        .unwrap();
    let pc_ctl = rphone.control(&d.id.unwrap()).unwrap();

    // Seek forward, then back.
    pc_ctl
        .command(PlayerCommand::Seek {
            position_ms: Some(20_000),
            delta_ms: None,
        })
        .unwrap();
    wait("computer at 20 s", || {
        (19_500..23_000).contains(&pc.player().position_ms())
    });
    wait("mirror at 20 s", || {
        (19_500..23_000).contains(&pc_ctl.position_ms())
    });
    pc_ctl
        .command(PlayerCommand::Seek {
            position_ms: None,
            delta_ms: Some(-15_000),
        })
        .unwrap();
    wait("computer back near 5 s", || {
        (4_500..9_000).contains(&pc.player().position_ms())
    });
    wait("mirror back near 5 s", || {
        (4_500..9_000).contains(&pc_ctl.position_ms())
    });

    // Skip forward twice and back once.
    pc_ctl.command(PlayerCommand::Next).unwrap();
    pc_ctl.command(PlayerCommand::Next).unwrap();
    wait("computer on song 2", || {
        title(&pc.player().snapshot()).as_deref() == Some("Song 2")
    });
    wait("mirror on song 2", || {
        pc_ctl.state().as_ref().and_then(title).as_deref() == Some("Song 2")
            && pc_ctl.queue().len() == 4
    });
    pc_ctl.command(PlayerCommand::Previous).unwrap();
    wait("computer on song 1", || {
        title(&pc.player().snapshot()).as_deref() == Some("Song 1")
    });
    wait("mirror position restarted", || {
        pc_ctl.position_ms() < 3_000
            && pc_ctl.state().as_ref().and_then(title).as_deref() == Some("Song 1")
    });
    assert_eq!(
        pc.player().queue_items().len(),
        4,
        "computer's queue intact"
    );

    // Non-blocking sends: a seek-bar drag from several threads arrives in
    // order (last seek wins) and shows in the mirror before the answer.
    let pc_ctl = Arc::new(pc_ctl);
    pc_ctl.send(
        PlayerCommand::Seek {
            position_ms: Some(25_000),
            delta_ms: None,
        },
        None,
    );
    assert!(
        (24_500..26_000).contains(&pc_ctl.position_ms()),
        "optimistic: {}",
        pc_ctl.position_ms()
    );
    for s in 1..=30u64 {
        pc_ctl.send(
            PlayerCommand::Seek {
                position_ms: Some(s * 500),
                delta_ms: None,
            },
            None,
        );
    }
    wait("computer at the last seek (15 s)", || {
        (14_500..17_500).contains(&pc.player().position_ms())
    });
    let skips: Vec<_> = (0..2)
        .map(|_| {
            let c = pc_ctl.clone();
            std::thread::spawn(move || c.send(PlayerCommand::Next, None))
        })
        .collect();
    for t in skips {
        t.join().unwrap();
    }
    // Two skips right after a seek burst: the engine's start note for the
    // track before them can be handled after the first skip, which used to
    // move the queue back so both skips landed on the same song.
    wait("two skips from two threads", || {
        title(&pc.player().snapshot()).as_deref() == Some("Song 3")
    });
    let pc_ctl = Arc::try_unwrap(pc_ctl).unwrap();

    // The phone's own queue and playback were never touched.
    let uids = |q: &[tonearm_app::QueueItem]| q.iter().map(|i| i.uid.clone()).collect::<Vec<_>>();
    assert_eq!(uids(&phone.player().queue_items()), uids(&phone_queue));
    let now = phone.player().snapshot();
    assert_eq!(now.playback, Playback::Paused);
    assert_eq!(title(&now), title(&phone_state));

    drop(pc_ctl);
    rpc.shutdown();
    rphone.shutdown();
    pc.shutdown();
    phone.shutdown();
}

/// Navidrome is set up on the phone only: the phone shares the server with
/// the computer (end-to-end encrypted session), the computer syncs it and
/// then plays Navidrome tracks handed over from the phone.
#[test]
fn a_phone_shares_its_navidrome_with_the_computer() {
    use tonearm_app::AppEvent;
    use tonearm_core::model::ProviderKind;
    use tonearm_testkit::servers::{FakeSong, SubsonicFakeOptions, subsonic};

    let dir = tempfile::tempdir().unwrap();
    let songs: Vec<FakeSong> = (0..2)
        .map(|i| {
            let f = dir.path().join(format!("srv/{i}.flac"));
            tonearm_testkit::write_audio(&f, &tonearm_testkit::Audio::secs(20.0)).unwrap();
            FakeSong {
                id: format!("id{i}"),
                title: format!("Remote {i}"),
                artist: "Server Band".into(),
                album: "On Air".into(),
                album_id: "al".into(),
                track: i + 1,
                duration_s: 20,
                folder: "1".into(),
                file: f,
            }
        })
        .collect();
    let server = subsonic(songs, "ann", "s3cret", SubsonicFakeOptions::default());
    let (phone, rphone) = app(dir.path(), "Phone");
    let (pc, rpc) = app(dir.path(), "Computer");
    let cfg = serde_json::json!({"base_url": server.base_url, "username": "ann"});
    let (sid, _) = phone
        .add_source(ProviderKind::Subsonic, "Navidrome", cfg, Some("s3cret"))
        .unwrap();
    phone
        .sync_source(sid, false, &Default::default(), &mut |_| {})
        .unwrap();
    assert!(
        pc.sources().unwrap().is_empty(),
        "the computer has no server"
    );

    let code = rpc.open_pairing();
    let d = rphone
        .pair(&format!("127.0.0.1:{}", rpc.port()), &code)
        .unwrap();
    let pc_id = d.id.unwrap();
    let mut events = pc.subscribe_events();
    let shared = phone.shareable_sources().unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(rphone.share_sources(&pc_id, &shared).unwrap(), "Computer");

    // The computer now has the server, its credential and its tracks.
    let ev = events.blocking_recv().unwrap();
    assert_eq!(
        ev,
        AppEvent::SourceShared {
            name: "Navidrome".into(),
            from: "Phone".into()
        }
    );
    match events.blocking_recv().unwrap() {
        AppEvent::SourceSynced { result: Ok(_), .. } => {}
        other => panic!("sync: {other:?}"),
    }
    let sources = pc.sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].kind, ProviderKind::Subsonic);
    let secrets = std::fs::read_to_string(dir.path().join("Computer/secrets.json")).unwrap();
    assert!(secrets.contains("s3cret"));

    // Sharing again updates, never duplicates.
    rphone.share_sources(&pc_id, &shared).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(pc.sources().unwrap().len(), 1);

    // Playback handed over from the phone plays on the computer, straight
    // from the server.
    let tracks = phone
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();
    phone.play_tracks(&tracks, 1).unwrap();
    wait("phone playing", || {
        phone.player().snapshot().playback == Playback::Playing
    });
    let ctl = rphone.control(&pc_id).unwrap();
    rphone.play_there(&ctl).unwrap();
    wait("computer plays Remote 1", || {
        let s = pc.player().snapshot();
        s.playback == Playback::Playing && title(&s).as_deref() == Some("Remote 1")
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(pc.player().position_ms() > 200, "audio is flowing");
    assert!(
        !pc.player().queue_items()[1].meta.unavailable,
        "resolved on the computer"
    );

    drop(ctl);
    rphone.shutdown();
    rpc.shutdown();
    phone.shutdown();
    pc.shutdown();
}
