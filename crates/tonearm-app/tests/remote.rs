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
    let end = Instant::now() + Duration::from_secs(10);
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
