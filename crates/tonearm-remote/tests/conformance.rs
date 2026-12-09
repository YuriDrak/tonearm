//! Conformance tests for PROTOCOL.md v1 (§14), over real localhost sockets.

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tonearm_remote::client::{Controller, Session};
use tonearm_remote::fake::FakePlayer;
use tonearm_remote::handoff::{TransferOptions, transfer};
use tonearm_remote::model::{
    InsertAt, ItemMeta, MediaHint, MediaRef, NamedPosition, NewItem, Origin, Playback, SourceRef,
};
use tonearm_remote::replica::{Apply, PlayerMirror};
use tonearm_remote::request::PlayerCommand;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::trust::{Grant, MemoryPeerStore, PeerStore};
use tonearm_remote::wire::ErrorCode;
use tonearm_remote::{Identity, RemoteError};

const CODE: &str = "246810";

struct Player {
    server: PlayerServer<FakePlayer>,
    fake: Arc<FakePlayer>,
    store: Arc<MemoryPeerStore>,
}

impl Player {
    fn addr(&self) -> String {
        self.server.local_addr().to_string()
    }
}

async fn player(name: &str, keepalive: Duration) -> Player {
    let mut cfg = ServerConfig::new(Identity::generate(), name);
    cfg.bind = "127.0.0.1:0".parse().unwrap();
    cfg.keepalive_timeout = keepalive;
    let fake = FakePlayer::new(&format!("{name}-"));
    let store = Arc::new(MemoryPeerStore::new());
    let server = PlayerServer::start(cfg, fake.clone(), store.clone())
        .await
        .unwrap();
    Player {
        server,
        fake,
        store,
    }
}

fn controller(name: &str) -> (Controller, Arc<MemoryPeerStore>) {
    let store = Arc::new(MemoryPeerStore::new());
    (
        Controller::new(Identity::generate(), name, store.clone()),
        store,
    )
}

async fn paired(p: &Player, c: &Controller) -> Session {
    p.server
        .open_pairing_window_with_code(CODE, Duration::from_secs(60));
    c.pair(&p.addr(), CODE).await.expect("pairing succeeds")
}

fn item(server: &str, n: usize) -> NewItem {
    NewItem {
        media: MediaRef {
            source: SourceRef {
                kind: "subsonic".into(),
                server: server.into(),
            },
            id: format!("song-{n}"),
            hint: MediaHint::default(),
        },
        meta: ItemMeta {
            title: format!("Song {n}"),
            artist: Some("Artist".into()),
            duration_ms: Some(200_000),
            ..Default::default()
        },
        origin: Origin::User,
    }
}

/// Appends `n` items in request-sized chunks (a request must fit in one frame).
async fn fill(s: &Session, server: &str, n: usize) {
    let all: Vec<NewItem> = (0..n).map(|i| item(server, i)).collect();
    for chunk in all.chunks(200) {
        let cmd = PlayerCommand::QueueInsert {
            at: InsertAt::Named(NamedPosition::End),
            items: chunk.to_vec(),
            if_version: None,
        };
        s.command(&cmd).await.unwrap();
    }
}

fn code_of(e: &RemoteError) -> Option<ErrorCode> {
    e.code()
}

// ---------------------------------------------------------------- pairing

#[tokio::test]
async fn pairing_pins_both_sides_and_allows_reconnect() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, cstore) = controller("phone");
    let s = paired(&p, &c).await;
    assert_eq!(s.welcome().device.id, p.server.device_id());
    assert_eq!(s.welcome().grant, Grant::Control);
    assert!(s.welcome().has("transfer"));
    assert!(
        p.store.get(&c.device_id()).is_some(),
        "player pinned controller"
    );
    assert!(
        cstore.get(&p.server.device_id()).is_some(),
        "controller pinned player"
    );
    assert!(!p.server.pairing_open(), "window closes after success");
    s.close().await;

    let s2 = c.connect(&p.addr()).await.expect("pinned reconnect");
    assert!(s2.ping().await.is_ok());
    assert_eq!(p.server.sessions().len(), 1);
}

#[tokio::test]
async fn wrong_code_fails_and_three_failures_close_the_window() {
    let p = player("pi", Duration::from_secs(45)).await;
    p.server
        .open_pairing_window_with_code(CODE, Duration::from_secs(60));
    for attempt in 0..3 {
        let (c, _) = controller("mallory");
        let e = c.pair(&p.addr(), "000000").await.unwrap_err();
        assert!(
            matches!(e, RemoteError::PairingFailed),
            "attempt {attempt}: {e:?}"
        );
        assert!(p.store.list().is_empty());
    }
    assert!(!p.server.pairing_open());
    let (c, _) = controller("alice");
    assert!(matches!(
        c.pair(&p.addr(), CODE).await.unwrap_err(),
        RemoteError::PairingFailed
    ));
}

#[tokio::test]
async fn pairing_without_open_window_is_rejected() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    assert!(matches!(
        c.pair(&p.addr(), CODE).await.unwrap_err(),
        RemoteError::PairingFailed
    ));
}

// ---------------------------------------------------------------- authentication

#[tokio::test]
async fn unpinned_controller_cannot_open_a_session() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("stranger");
    let e = c.connect(&p.addr()).await.unwrap_err();
    assert!(matches!(e, RemoteError::UnknownPeer(_)), "{e:?}");
}

#[tokio::test]
async fn revoked_controller_is_disconnected_and_refused() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    let s = paired(&p, &c).await;
    assert!(p.server.revoke(&c.device_id()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(s.ping().await.is_err(), "open session was closed");
    // The controller still pins the player, so it gets past its own check and
    // the player closes the connection with 4003.
    let e = c.connect(&p.addr()).await.unwrap_err();
    assert!(
        matches!(
            e,
            RemoteError::Closed(Some(4003)) | RemoteError::Closed(None)
        ),
        "{e:?}"
    );
}

#[tokio::test]
async fn observe_grant_can_read_but_not_command() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("dashboard");
    paired(&p, &c).await.close().await;
    let mut rec = p.store.get(&c.device_id()).unwrap();
    rec.grant = Grant::Observe;
    p.store.upsert(rec);
    let s = c.connect(&p.addr()).await.unwrap();
    assert_eq!(s.welcome().grant, Grant::Observe);
    assert!(
        s.request("state.subscribe", json!({"since": null}))
            .await
            .is_ok()
    );
    let e = s.command(&PlayerCommand::Play).await.unwrap_err();
    assert_eq!(code_of(&e), Some(ErrorCode::Forbidden));
}

// ---------------------------------------------------------------- framing and versions

#[tokio::test]
async fn version_mismatch_and_wrong_path_are_rejected() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/tonearm/v1", p.addr()))
        .await
        .unwrap();
    let hello = json!({"proto":"tonearm-remote","versions":[99],"mode":"session",
                       "id": Identity::generate().device_id(), "name":"future"});
    ws.send(Message::Binary(serde_json::to_vec(&hello).unwrap().into()))
        .await
        .unwrap();
    let Some(Ok(Message::Binary(b))) = ws.next().await else {
        panic!("expected reply")
    };
    let reply: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(reply["error"], "version_mismatch");
    assert_eq!(reply["versions"], json!([1]));
    match ws.next().await {
        Some(Ok(Message::Close(Some(f)))) => assert_eq!(u16::from(f.code), 4001),
        other => panic!("expected close 4001, got {other:?}"),
    }

    assert!(
        tokio_tungstenite::connect_async(format!("ws://{}/other", p.addr()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn text_frames_before_hello_close_the_connection() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/tonearm/v1", p.addr()))
        .await
        .unwrap();
    ws.send(Message::Text("hello".into())).await.unwrap();
    match ws.next().await {
        Some(Ok(Message::Close(Some(f)))) => assert_eq!(u16::from(f.code), 4000),
        other => panic!("expected close 4000, got {other:?}"),
    }
}

// ---------------------------------------------------------------- requests and state

#[tokio::test]
async fn unknown_requests_are_unsupported_and_session_survives() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    let s = paired(&p, &c).await;
    let e = s.request("player.teleport", json!({})).await.unwrap_err();
    assert_eq!(code_of(&e), Some(ErrorCode::Unsupported));
    let e = s
        .request("player.set_volume", json!({"volume": 7}))
        .await
        .unwrap_err();
    assert_eq!(code_of(&e), Some(ErrorCode::BadRequest));
    assert!(s.ping().await.is_ok());
}

#[tokio::test]
async fn mirror_tracks_commands_from_another_controller() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c1, _) = controller("phone");
    let (c2, _) = controller("laptop");
    let s1 = paired(&p, &c1).await;
    let mut s2 = paired(&p, &c2).await;

    fill(&s1, "srv", 2_000).await; // large enough to need several pages
    let mut mirror = PlayerMirror::default();
    mirror.subscribe(&s2).await.unwrap();
    assert_eq!(mirror.queue.items().len(), 2_000);

    s1.command(&PlayerCommand::Start {
        index: 5,
        position_ms: 30_000,
    })
    .await
    .unwrap();
    s1.command(&PlayerCommand::SetVolume {
        volume: Some(0.4),
        delta: None,
    })
    .await
    .unwrap();
    s1.command(&PlayerCommand::SetRepeat(
        tonearm_remote::model::Repeat::All,
    ))
    .await
    .unwrap();
    let uid = mirror.queue.items()[10].uid.clone();
    s1.command(&PlayerCommand::QueueMove {
        uid,
        to: 0,
        if_version: None,
    })
    .await
    .unwrap();
    let uid = mirror.queue.items()[3].uid.clone();
    s1.command(&PlayerCommand::QueueRemove {
        uids: vec![uid],
        if_version: None,
    })
    .await
    .unwrap();
    s1.command(&PlayerCommand::QueueInsert {
        at: InsertAt::Named(NamedPosition::Next),
        items: vec![item("srv", 9_999)],
        if_version: None,
    })
    .await
    .unwrap();

    // Drain events until the mirror matches the player's authoritative state.
    let (want_state, want_items) = p.fake.snapshot();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while mirror.state.version() != Some(want_state.version)
        || mirror.queue.version() != Some(want_state.queue.version)
    {
        let ev = tokio::time::timeout_at(deadline, s2.next_event())
            .await
            .expect("events arrive")
            .unwrap();
        if mirror.on_event(&ev) == Apply::Resync {
            mirror.subscribe(&s2).await.unwrap();
        }
    }
    assert_eq!(mirror.queue.items(), &want_items[..]);
    let got = mirror.state.state().unwrap();
    assert_eq!(got.volume, 0.4);
    assert_eq!(got.playback, Playback::Playing);
    assert_eq!(
        got.current.as_ref().map(|c| &c.item.uid),
        want_state.current.as_ref().map(|c| &c.item.uid)
    );
    let now = s2.player_now_ms();
    assert!(got.position.position_at(now, None) >= 30_000);
}

#[tokio::test]
async fn optimistic_concurrency_reports_conflict() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    let s = paired(&p, &c).await;
    fill(&s, "srv", 3).await;
    let v = p.fake.snapshot().0.queue.version;
    s.command(&PlayerCommand::QueueClear {
        if_version: Some(v),
    })
    .await
    .unwrap();
    let e = s
        .command(&PlayerCommand::QueueClear {
            if_version: Some(v),
        })
        .await
        .unwrap_err();
    assert_eq!(code_of(&e), Some(ErrorCode::Conflict));
    match e {
        RemoteError::Response(b) => assert_eq!(b.version, Some(v + 1)),
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------- handoff

#[tokio::test]
async fn transfer_moves_queue_position_and_pauses_source() {
    let a = player("kitchen", Duration::from_secs(45)).await;
    let b = player("living-room", Duration::from_secs(45)).await;
    b.fake.set_unresolvable_server("phone-only");
    let (c, _) = controller("phone");
    let sa = paired(&a, &c).await;
    let sb = paired(&b, &c).await;

    fill(&sa, "srv", 400).await;
    sa.command(&PlayerCommand::QueueInsert {
        at: InsertAt::Named(NamedPosition::End),
        items: vec![item("phone-only", 1)],
        if_version: None,
    })
    .await
    .unwrap();
    sa.command(&PlayerCommand::Start {
        index: 7,
        position_ms: 42_000,
    })
    .await
    .unwrap();

    let report = transfer(&sa, &sb, &TransferOptions::default())
        .await
        .unwrap();
    assert_eq!(report.items, 401);
    assert_eq!(report.start_index, 7);
    assert!(report.playing);
    assert!(
        report.position_ms >= 42_000 && report.position_ms < 45_000,
        "{}",
        report.position_ms
    );
    assert_eq!(report.unresolved.len(), 1);

    let (sta, _) = a.fake.snapshot();
    let (stb, items_b) = b.fake.snapshot();
    assert_eq!(sta.playback, Playback::Paused);
    assert_eq!(stb.playback, Playback::Playing);
    assert_eq!(items_b.len(), 401);
    assert_eq!(stb.current.unwrap().item.media.id, "song-7");
    assert!(items_b.last().unwrap().meta.unavailable);
}

#[tokio::test]
async fn source_queue_is_frozen_for_other_controllers_until_commit_or_abort() {
    let a = player("kitchen", Duration::from_secs(45)).await;
    let (c1, _) = controller("phone");
    let (c2, _) = controller("laptop");
    let s1 = paired(&a, &c1).await;
    let s2 = paired(&a, &c2).await;
    fill(&s1, "srv", 3).await;

    s1.request(
        "transfer.prepare",
        json!({"transfer_id":"t1","role":"source"}),
    )
    .await
    .unwrap();
    let e = s2
        .command(&PlayerCommand::QueueClear { if_version: None })
        .await
        .unwrap_err();
    assert_eq!(code_of(&e), Some(ErrorCode::Busy));
    // Reads and non-queue commands still work.
    assert!(
        s2.request("queue.get", json!({"offset":0,"limit":10}))
            .await
            .is_ok()
    );
    assert!(
        s2.command(&PlayerCommand::SetVolume {
            volume: Some(0.1),
            delta: None
        })
        .await
        .is_ok()
    );
    let e = s2
        .request(
            "transfer.prepare",
            json!({"transfer_id":"t2","role":"source"}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&e), Some(ErrorCode::Busy));

    s1.request(
        "transfer.abort",
        json!({"transfer_id":"t1","role":"source"}),
    )
    .await
    .unwrap();
    assert!(
        s2.command(&PlayerCommand::QueueClear { if_version: None })
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn failed_transfer_restores_the_target() {
    let a = player("kitchen", Duration::from_secs(45)).await;
    let b = player("living-room", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    let sa = paired(&a, &c).await;
    let sb = paired(&b, &c).await;
    // Empty source queue: transfer must fail before touching the target.
    let e = transfer(&sa, &sb, &TransferOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(e, RemoteError::Rejected(_)));
    assert!(b.fake.snapshot().1.is_empty());
    // The source is not left frozen.
    fill(&sa, "srv", 1).await;
}

// ---------------------------------------------------------------- liveness

#[tokio::test]
async fn silent_sessions_are_closed_by_keepalive() {
    let p = player("pi", Duration::from_millis(300)).await;
    let (mut c, _) = controller("phone");
    c.timing.ping_interval = Duration::from_secs(60);
    let s = paired(&p, &c).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(s.ping().await.is_err());
    assert!(p.server.sessions().is_empty());
}

#[tokio::test]
async fn shutdown_closes_sessions() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    let mut s = paired(&p, &c).await;
    p.server.shutdown().await;
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        while s.next_event().await.is_some() {}
    })
    .await;
    assert!(ended.is_ok(), "event stream ends after shutdown");
}

#[tokio::test]
async fn oversized_queue_edits_degrade_to_reset() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (c, _) = controller("phone");
    let mut s = paired(&p, &c).await;
    let mut mirror = PlayerMirror::default();
    mirror.subscribe(&s).await.unwrap();
    // The backend applies one large insert (as the app might after "play album"),
    // which the player cannot describe in a single event frame.
    let items = (0..2_000).map(|i| item("srv", i)).collect();
    p.fake
        .apply_local(PlayerCommand::QueueInsert {
            at: InsertAt::Index(0),
            items,
            if_version: None,
        })
        .unwrap();
    let mut saw_resync = false;
    while mirror.queue.version() != Some(p.fake.snapshot().0.queue.version) {
        let ev = tokio::time::timeout(Duration::from_secs(5), s.next_event())
            .await
            .unwrap()
            .unwrap();
        if mirror.on_event(&ev) == Apply::Resync {
            saw_resync = true;
            mirror.subscribe(&s).await.unwrap();
        }
    }
    assert!(saw_resync);
    assert_eq!(mirror.queue.items().len(), 2_000);
}

#[tokio::test]
async fn oversized_frames_are_refused_before_authentication() {
    let p = player("pi", Duration::from_secs(45)).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/tonearm/v1", p.addr()))
        .await
        .unwrap();
    let _ = ws.send(Message::Binary(vec![0u8; 1 << 20].into())).await;
    // The player drops the connection instead of buffering a 1 MiB frame.
    let next = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("player reacts");
    assert!(!matches!(next, Some(Ok(Message::Binary(_)))), "{next:?}");
}
