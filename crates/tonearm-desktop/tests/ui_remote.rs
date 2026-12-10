//! Remote control through the desktop UI (offscreen): pair with a hub and a
//! second device from the Devices page, control it, play on it, and move
//! playback back. Everything runs in-process on localhost with silent outputs.

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Model, PhysicalSize};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::remote::{RemoteConfig, RemoteService};
use tonearm_app::{AppConfig, AppCore, Playback, PlayerOptions};
use tonearm_playback::output::NullOutput;
use tonearm_remote::Identity;
use tonearm_remote::hub::{HubBackend, NoPlayer};
use tonearm_remote::model::Role;
use tonearm_remote::relay::RelayTable;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::trust::MemoryPeerStore;
use tonearm_testkit::{Tags, track};

struct Offscreen {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

fn wait(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn instance(dir: &std::path::Path, name: &str) -> (Arc<AppCore>, Arc<RemoteService>) {
    let core = Arc::new(
        AppCore::open(
            AppConfig {
                data_dir: dir.join(name),
                player: PlayerOptions::default(),
            },
            Box::new(NullOutput::new(44_100)),
        )
        .unwrap(),
    );
    let remote = RemoteService::start(
        core.player().clone(),
        &dir.join(name),
        Some(RemoteConfig {
            name: name.into(),
            port: 0,
            discovery: false,
            ..Default::default()
        }),
    )
    .unwrap();
    (core, Arc::new(remote))
}

#[test]
fn devices_page_controls_another_player() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(1000, 700));
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
        start: Instant::now(),
    }))
    .unwrap();
    tonearm_desktop::set_inline_mode();

    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for i in 0..2 {
        track(
            &music,
            &format!("{i}.flac"),
            30.0,
            &Tags::basic(&format!("Song {i}"), "Artist", "Album"),
        );
    }

    let hub_rt = tokio::runtime::Runtime::new().unwrap();
    let relays = RelayTable::new();
    let store = Arc::new(MemoryPeerStore::new());
    let hub = hub_rt.block_on(async {
        let backend = HubBackend::new(NoPlayer::new(), store.clone(), relays.clone());
        let mut cfg = ServerConfig::new(Identity::generate(), "Hub");
        cfg.bind = "127.0.0.1:0".parse().unwrap();
        cfg.roles = vec![Role::Hub];
        cfg.relay = Some(relays);
        PlayerServer::start(cfg, backend, store).await.unwrap()
    });
    let hub_addr = hub.local_addr().to_string();

    let (a, ra) = instance(dir.path(), "Desk");
    let (b, rb) = instance(dir.path(), "Kitchen");
    a.add_music_folder(&music).unwrap();
    a.scan(false, &Default::default(), &mut |_| {}).unwrap();
    hub.open_pairing_window_with_code("222222", Duration::from_secs(60));
    rb.pair(&hub_addr, "222222").unwrap();

    let ui = tonearm_desktop::build(a.clone(), Some(ra.clone()), None).unwrap();
    let w = &ui.window;
    w.show().unwrap();

    // Pair with the hub and with the kitchen from the Devices page.
    w.invoke_show_devices();
    assert_eq!(w.get_page(), 5);
    assert_eq!(w.get_my_name(), "Desk");
    hub.open_pairing_window_with_code("333333", Duration::from_secs(60));
    w.invoke_pair_device(hub_addr.as_str().into(), "333 333".into());
    assert!(w.get_status().contains("(hub)"), "{}", w.get_status());
    let code = rb.open_pairing();
    w.invoke_pair_device(
        format!("127.0.0.1:{}", rb.port()).into(),
        code.as_str().into(),
    );
    assert!(
        w.get_status().starts_with("Paired with Kitchen"),
        "{}",
        w.get_status()
    );

    wait("kitchen online via hub", || ra.hub_connected());
    w.invoke_show_devices();
    let kitchen = w
        .get_devices()
        .iter()
        .find(|d| d.name == "Kitchen")
        .expect("kitchen listed");
    assert!(kitchen.paired && kitchen.controllable);
    assert!(
        w.get_hub_status().starts_with("online"),
        "{}",
        w.get_hub_status()
    );

    // Control it: the album's play button now plays on the kitchen.
    w.invoke_control_device(kitchen.id.clone());
    assert_eq!(w.get_controlling(), "Kitchen");
    w.invoke_show_all_tracks();
    w.invoke_play_track(1);
    wait("kitchen plays song 1", || {
        let s = b.player().snapshot();
        s.playback == Playback::Playing
            && s.current.map(|c| c.item.meta.title) == Some("Song 1".into())
    });
    assert_eq!(
        a.player().snapshot().playback,
        Playback::Stopped,
        "the desk itself stays silent"
    );
    w.invoke_toggle();
    wait("kitchen paused", || {
        b.player().snapshot().playback == Playback::Paused
    });
    w.invoke_toggle();
    wait("kitchen resumed", || {
        b.player().snapshot().playback == Playback::Playing
    });
    // The mirror re-fetches the queue after the replace (a `reset` delta).
    wait("the queue page shows the kitchen's queue", || {
        w.invoke_show_queue();
        w.get_queue().row_count() == 2
    });
    assert_eq!(w.get_np_title(), "Song 1");

    // Move playback to this device.
    w.invoke_play_here();
    assert_eq!(w.get_controlling(), "");
    wait("desk plays song 1", || {
        let s = a.player().snapshot();
        s.playback == Playback::Playing
            && s.current.map(|c| c.item.meta.title) == Some("Song 1".into())
    });
    wait("kitchen paused again", || {
        b.player().snapshot().playback == Playback::Paused
    });

    // "Play there" from the device list moves it back.
    w.invoke_move_to(kitchen.id.clone());
    assert_eq!(w.get_controlling(), "Kitchen");
    wait("kitchen plays again", || {
        b.player().snapshot().playback == Playback::Playing
    });
    w.invoke_control_local();
    assert_eq!(w.get_controlling(), "");

    drop(ui);
    a.shutdown();
    b.shutdown();
    hub_rt.block_on(hub.shutdown());
}
