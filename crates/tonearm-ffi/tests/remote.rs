//! Remote control through the binding API, as the Android app uses it: an
//! in-process hub, a "phone" core and a "desk" core on localhost, silent.

use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::remote::RemoteConfig;
use tonearm_core::model::{LibraryFilter, Page, SortOrder, TrackSort};
use tonearm_ffi::{Command, Core};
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

fn core(dir: &std::path::Path, name: &str, kind: DeviceKind) -> Arc<Core> {
    let c = Core::open_with(
        dir.join(name).to_string_lossy().into_owned(),
        Box::new(NullOutput::new(44_100)),
    )
    .unwrap();
    c.start_remote_with(RemoteConfig {
        name: name.into(),
        kind,
        port: 0,
        discovery: false,
        hub: None,
    })
    .unwrap();
    c
}

#[test]
fn phone_controls_desk_and_moves_playback() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for i in 0..3 {
        track(
            &music,
            &format!("{i}.flac"),
            30.0,
            &Tags::basic(&format!("Song {i}"), "Band", "Album"),
        );
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let relays = RelayTable::new();
    let store = Arc::new(MemoryPeerStore::new());
    let hub = rt.block_on(async {
        let backend = HubBackend::new(NoPlayer::new(), store.clone(), relays.clone());
        let mut cfg = ServerConfig::new(Identity::generate(), "Hub");
        cfg.bind = "127.0.0.1:0".parse().unwrap();
        cfg.roles = vec![Role::Hub];
        cfg.relay = Some(relays);
        PlayerServer::start(cfg, backend, store).await.unwrap()
    });
    let hub_addr = hub.local_addr().to_string();

    let phone = core(dir.path(), "Phone", DeviceKind::Phone);
    let desk = core(dir.path(), "Desk", DeviceKind::Desktop);
    phone.app().add_music_folder(&music).unwrap();
    phone
        .app()
        .scan(false, &Default::default(), &mut |_| {})
        .unwrap();

    for c in [&phone, &desk] {
        hub.open_pairing_window_with_code("444444", Duration::from_secs(60));
        assert!(
            c.pair_device(hub_addr.clone(), "444 444".into())
                .unwrap()
                .is_hub
        );
    }
    let code = desk.allow_pairing().unwrap();
    let desk_info = desk.remote_info().unwrap();
    let paired = phone
        .pair_device(format!("127.0.0.1:{}", desk_info.port), code)
        .unwrap();
    assert_eq!(
        (paired.name.as_str(), paired.id.as_str()),
        ("Desk", desk_info.id.as_str())
    );
    wait("hub online", || phone.hub_status().starts_with("online"));
    wait("desk listed", || {
        phone
            .devices()
            .iter()
            .any(|d| d.name == "Desk" && d.paired && d.online)
    });

    // Control the desk: the phone's library plays there, the phone stays silent.
    assert_eq!(phone.control_device(desk_info.id.clone()).unwrap(), "Desk");
    assert_eq!(phone.controlling().as_deref(), Some("Desk"));
    let ids: Vec<i64> = phone
        .app()
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap()
        .iter()
        .map(|t| t.id.0)
        .collect();
    phone.play_tracks(ids, 1).unwrap();
    wait("desk plays song 1", || {
        let n = desk.now_playing();
        n.playing && n.title == "Song 1"
    });
    assert!(
        !phone.app().player().snapshot().current.is_some(),
        "the phone itself plays nothing"
    );
    wait("phone shows the desk's state", || {
        phone.now_playing().title == "Song 1" && phone.queue().len() == 3
    });

    phone.command(Command::Toggle).unwrap();
    wait("desk paused", || !desk.now_playing().playing);
    phone.command(Command::Toggle).unwrap();
    wait("desk resumed", || desk.now_playing().playing);

    // Move playback to the phone, then back to the desk.
    phone.play_here().unwrap();
    assert_eq!(phone.controlling(), None);
    wait("phone plays song 1", || {
        let n = phone.now_playing();
        n.playing && n.title == "Song 1"
    });
    wait("desk paused again", || !desk.now_playing().playing);
    assert_eq!(phone.play_there(desk_info.id.clone()).unwrap(), "Desk");
    wait("desk plays again", || desk.now_playing().playing);
    wait("phone paused", || {
        !phone
            .app()
            .player()
            .snapshot()
            .playback
            .eq(&tonearm_app::Playback::Playing)
    });

    phone.control_local();
    phone.shutdown();
    desk.shutdown();
    rt.block_on(hub.shutdown());
}

/// Bursts of commands from a controller arrive in order: dragging the seek
/// bar sends many seeks (the last one wins) and quick skips all count.
#[test]
fn command_bursts_reach_the_controlled_device_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for i in 0..6 {
        track(
            &music,
            &format!("{i}.flac"),
            60.0,
            &Tags::basic(&format!("Song {i}"), "Band", "Album"),
        );
    }
    let phone = core(dir.path(), "Phone", DeviceKind::Phone);
    let desk = core(dir.path(), "Desk", DeviceKind::Desktop);
    desk.app().add_music_folder(&music).unwrap();
    desk.app()
        .scan(false, &Default::default(), &mut |_| {})
        .unwrap();
    let ids: Vec<i64> = desk
        .app()
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap()
        .iter()
        .map(|t| t.id.0)
        .collect();
    desk.play_tracks(ids, 0).unwrap();
    let code = desk.allow_pairing().unwrap();
    let info = desk.remote_info().unwrap();
    phone
        .pair_device(format!("127.0.0.1:{}", info.port), code)
        .unwrap();
    phone.control_device(info.id.clone()).unwrap();
    wait("desk playing", || desk.now_playing().playing);

    for round in 0..5 {
        // A drag across the bar: 40 seeks ending at 50 s.
        for s in 1..=40u64 {
            phone
                .command(Command::Seek {
                    position_ms: s * 1_250,
                })
                .unwrap();
        }
        wait(&format!("round {round}: desk at the last seek"), || {
            (49_000..53_000).contains(&desk.now_playing().position_ms)
        });
        // Back to the start for the next round.
        phone.command(Command::Seek { position_ms: 0 }).unwrap();
        wait("rewound", || desk.now_playing().position_ms < 3_000);
    }
    // The phone's own player is separate: local commands (audio focus,
    // headset buttons, the lock screen) never reach the controlled desk.
    phone.local_command(Command::Pause).unwrap();
    phone.local_command(Command::Next).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(desk.now_playing().playing, "desk keeps playing");
    assert!(
        !phone.local_now_playing().has_item,
        "phone plays nothing itself"
    );
    assert!(phone.local_queue().is_empty());
    assert!(phone.queue().len() == 6, "the UI shows the desk's queue");
    // Three quick skips land three tracks further on.
    for _ in 0..3 {
        phone.command(Command::Next).unwrap();
    }
    wait("desk on song 3", || desk.now_playing().title == "Song 3");
    wait("phone shows song 3", || {
        phone.now_playing().title == "Song 3"
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(desk.now_playing().title, "Song 3", "no extra skips");
    phone.control_local();
    phone.shutdown();
    desk.shutdown();
}
