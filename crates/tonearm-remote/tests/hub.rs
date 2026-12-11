//! Hub role (PROTOCOL.md §16) with three in-process instances on localhost:
//! a hub, a player that reaches it through an uplink, and a controller that
//! controls the player only through the hub's relay.

use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_remote::Identity;
use tonearm_remote::client::{Controller, Session};
use tonearm_remote::fake::FakePlayer;
use tonearm_remote::hub::{
    self, HubBackend, NoPlayer, Registration, Uplink, UplinkConfig, UplinkStatus,
};
use tonearm_remote::model::{
    DeviceKind, InsertAt, ItemMeta, MediaHint, MediaRef, NamedPosition, NewItem, Origin, Playback,
    Role, SourceRef,
};
use tonearm_remote::relay::RelayTable;
use tonearm_remote::request::PlayerCommand;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::trust::MemoryPeerStore;
use tonearm_remote::wire::ErrorCode;

const CODE: &str = "135790";

fn item() -> NewItem {
    NewItem {
        media: MediaRef {
            source: SourceRef {
                kind: "subsonic".into(),
                server: "aa".into(),
            },
            id: "song".into(),
            hint: MediaHint::default(),
        },
        meta: ItemMeta {
            title: "Song".into(),
            duration_ms: Some(200_000),
            ..Default::default()
        },
        origin: Origin::User,
    }
}

/// Waits for a `hub.devices_changed` event whose `Desk` entry satisfies `pred`.
async fn wait_registry(s: &mut Session, pred: impl Fn(&hub::HubDevice) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let ev = tokio::time::timeout(left, s.next_event())
            .await
            .expect("registry event")
            .expect("open");
        if ev.t != "hub.devices_changed" {
            continue;
        }
        let devices: Vec<hub::HubDevice> = serde_json::from_value(ev.b["devices"].clone()).unwrap();
        if devices.iter().any(|d| d.name == "Desk" && pred(d)) {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_state_cache_and_relay() {
    // Hub (no player of its own).
    let relays = RelayTable::new();
    let hub_store = Arc::new(MemoryPeerStore::new());
    let backend = HubBackend::new(NoPlayer::new(), hub_store.clone(), relays.clone());
    let mut cfg = ServerConfig::new(Identity::generate(), "Home hub");
    cfg.bind = "127.0.0.1:0".parse().unwrap();
    cfg.kind = DeviceKind::Headless;
    cfg.roles = vec![Role::Hub];
    cfg.relay = Some(relays);
    let hub_server = PlayerServer::start(cfg, backend, hub_store).await.unwrap();
    let hub_addr = hub_server.local_addr().to_string();

    // Player device: one identity and peer store for its endpoint and its uplink.
    let p_identity = Identity::generate();
    let p_store = Arc::new(MemoryPeerStore::new());
    let fake = FakePlayer::new("p-");
    let mut pcfg = ServerConfig::new(p_identity.clone(), "Desk");
    pcfg.bind = "127.0.0.1:0".parse().unwrap();
    let p_server = Arc::new(
        PlayerServer::start(pcfg, fake.clone(), p_store.clone())
            .await
            .unwrap(),
    );
    let p_ctl = Arc::new(Controller::new(p_identity.clone(), "Desk", p_store.clone()));
    hub_server.open_pairing_window_with_code(CODE, Duration::from_secs(60));
    p_ctl
        .pair(&hub_addr, CODE)
        .await
        .expect("player pairs with hub")
        .close()
        .await;

    let mut uplink = Uplink::start(
        p_ctl.clone(),
        Some((p_server.clone(), fake.clone())),
        UplinkConfig {
            hub_addr: hub_addr.clone(),
            registration: Registration {
                name: Some("Desk".into()),
                kind: DeviceKind::Desktop,
                roles: vec![Role::Player, Role::Controller],
                relay: true,
                addrs: vec![p_server.local_addr().to_string()],
            },
            state_interval: Duration::from_millis(100),
        },
    );
    while uplink.status() != UplinkStatus::Online {
        tokio::time::timeout(Duration::from_secs(5), uplink.changed())
            .await
            .expect("uplink online");
    }

    // Controller: pairs with the hub, and once with the player (e.g. on the LAN).
    let c_store = Arc::new(MemoryPeerStore::new());
    let c = Controller::new(Identity::generate(), "Phone", c_store);
    hub_server.open_pairing_window_with_code(CODE, Duration::from_secs(60));
    let mut hub_s = c
        .pair(&hub_addr, CODE)
        .await
        .expect("controller pairs with hub");
    assert!(hub_s.welcome().has(hub::CAPABILITY));
    p_server.open_pairing_window_with_code(CODE, Duration::from_secs(60));
    c.pair(&p_server.local_addr().to_string(), CODE)
        .await
        .unwrap()
        .close()
        .await;

    // Registry: the player is online, reachable by relay, with its state.
    let devices = hub::devices(&hub_s).await.unwrap();
    let desk = devices
        .iter()
        .find(|d| d.name == "Desk")
        .expect("desk listed");
    assert_eq!(desk.id, p_identity.device_id());
    assert!(desk.online && desk.relay);
    assert_eq!(desk.kind, DeviceKind::Desktop);
    assert_eq!(desk.state.as_ref().unwrap().playback, Playback::Stopped);
    assert!(
        devices.iter().any(|d| d.name == "Phone" && !d.online),
        "pinned but not registered"
    );
    hub_s.request("hub.subscribe", json!({})).await.unwrap();

    // Control the player only through the relay.
    let via = hub::connect_via(&c, &hub_s, &hub_addr, &p_identity.device_id())
        .await
        .expect("relayed session");
    assert_eq!(via.peer_id(), &p_identity.device_id());
    via.command(&PlayerCommand::QueueInsert {
        at: InsertAt::Named(NamedPosition::End),
        items: vec![item()],
        if_version: None,
    })
    .await
    .unwrap();
    via.command(&PlayerCommand::Play).await.unwrap();
    assert_eq!(fake.snapshot().0.playback, Playback::Playing);
    assert!(via.ping().await.is_ok());

    // The hub's state cache follows the player.
    wait_registry(&mut hub_s, |d| {
        d.state
            .as_ref()
            .is_some_and(|s| s.playback == Playback::Playing)
    })
    .await;

    // A device that is not registered cannot be reached.
    let stranger = Identity::generate().device_id();
    match hub::connect_via(&c, &hub_s, &hub_addr, &stranger).await {
        Err(e) => assert_eq!(e.code(), Some(ErrorCode::Unavailable)),
        Ok(_) => panic!("relay to an unknown device"),
    }

    // A forged token is refused at the HTTP level.
    let bad = format!("ws://{hub_addr}/tonearm/v1/relay/nope?t=nope");
    assert!(c.connect_url(&bad).await.is_err());

    // The player going away is visible in the registry.
    drop(uplink);
    wait_registry(&mut hub_s, |d| !d.online).await;
    via.close().await;

    // Removing it at the hub (§16.4a) drops it from the registry and unpairs it.
    hub::forget(&hub_s, &p_identity.device_id()).await.unwrap();
    let devices = hub::devices(&hub_s).await.unwrap();
    assert!(devices.iter().all(|d| d.name != "Desk"), "{devices:?}");
    assert!(
        p_ctl.connect(&hub_addr).await.is_err(),
        "a forgotten device must pair again"
    );
}
