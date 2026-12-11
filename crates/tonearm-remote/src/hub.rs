//! Hub role (PROTOCOL.md §16): device registry, state cache and relay.
//!
//! * [`HubBackend`] wraps a player backend (or [`NoPlayer`] for a hub that does
//!   not play) and answers `hub.*` requests. Serve it with a
//!   [`crate::server::PlayerServer`] whose config carries the same
//!   [`RelayTable`].
//! * [`Uplink`] is the device side: it keeps a session to the hub, registers,
//!   shares the local player's state and accepts relayed sessions.
//! * [`devices`] and [`connect_via`] are the controller side.

use crate::backend::{BackendEvent, Caller, EventTarget, PlayerBackend};
use crate::client::{Backoff, Controller, Session};
use crate::error::{RemoteError, Result};
use crate::id::DeviceId;
use crate::model::{DeviceKind, PlayerState, QueuePage, Role};
use crate::relay::{RelayTable, RelayTicket};
use crate::request::PlayerCommand;
use crate::server::PlayerServer;
use crate::trust::PeerStore;
use crate::wire::{ErrorBody, ErrorCode};
use crate::{WS_PATH, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};

/// Capability announced by hubs.
pub const CAPABILITY: &str = "hub";

/// One registry entry (`hub.devices`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubDevice {
    pub id: DeviceId,
    pub name: String,
    #[serde(default)]
    pub kind: DeviceKind,
    #[serde(default)]
    pub roles: Vec<Role>,
    pub online: bool,
    #[serde(default)]
    pub relay: bool,
    #[serde(default)]
    pub last_seen_ms: i64,
    #[serde(default)]
    pub addrs: Vec<String>,
    #[serde(default)]
    pub state: Option<PlayerState>,
}

/// `hub.register` body.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Registration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: DeviceKind,
    #[serde(default)]
    pub roles: Vec<Role>,
    #[serde(default)]
    pub relay: bool,
    #[serde(default)]
    pub addrs: Vec<String>,
}

/// A backend with no player: the hub only brokers.
#[derive(Debug)]
pub struct NoPlayer {
    events: broadcast::Sender<BackendEvent>,
}

impl NoPlayer {
    pub fn new() -> Arc<Self> {
        Arc::new(NoPlayer {
            events: broadcast::channel(4).0,
        })
    }
}

impl PlayerBackend for NoPlayer {
    fn capabilities(&self) -> Vec<String> {
        Vec::new()
    }
    fn state(&self) -> PlayerState {
        PlayerState::default()
    }
    fn queue_page(&self, offset: usize, _limit: usize, _budget: usize) -> QueuePage {
        QueuePage {
            version: 0,
            offset,
            items: Vec::new(),
            total: 0,
        }
    }
    fn subscribe(&self) -> broadcast::Receiver<BackendEvent> {
        self.events.subscribe()
    }
    async fn execute(&self, _cmd: PlayerCommand) -> std::result::Result<Value, ErrorBody> {
        Err(ErrorBody::new(
            ErrorCode::Unavailable,
            "this hub does not play",
        ))
    }
}

struct Entry {
    device: HubDevice,
    session: Option<u64>,
}

/// See module docs.
pub struct HubBackend<B: PlayerBackend> {
    player: Arc<B>,
    peers: Arc<dyn PeerStore>,
    relays: Arc<RelayTable>,
    registry: Mutex<HashMap<DeviceId, Entry>>,
    subscribers: Mutex<HashSet<u64>>,
    events: broadcast::Sender<BackendEvent>,
}

impl<B: PlayerBackend> std::fmt::Debug for HubBackend<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubBackend").finish_non_exhaustive()
    }
}

fn bad(e: impl std::fmt::Display) -> ErrorBody {
    ErrorBody::new(ErrorCode::BadRequest, e.to_string())
}

impl<B: PlayerBackend> HubBackend<B> {
    /// Must be called inside a tokio runtime (it forwards the player's events).
    pub fn new(player: Arc<B>, peers: Arc<dyn PeerStore>, relays: Arc<RelayTable>) -> Arc<Self> {
        let (events, _) = broadcast::channel(512);
        let hub = Arc::new(HubBackend {
            player: player.clone(),
            peers,
            relays,
            registry: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(HashSet::new()),
            events: events.clone(),
        });
        let mut rx = player.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        let _ = events.send(ev);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        hub
    }

    /// The registry: pinned devices, online or not.
    pub fn devices(&self) -> Vec<HubDevice> {
        let reg = self.registry.lock().unwrap();
        let mut out: Vec<HubDevice> = reg.values().map(|e| e.device.clone()).collect();
        for p in self.peers.list() {
            if !reg.contains_key(&p.id) {
                out.push(HubDevice {
                    id: p.id,
                    name: p.name,
                    kind: DeviceKind::Other,
                    roles: Vec::new(),
                    online: false,
                    relay: false,
                    last_seen_ms: 0,
                    addrs: p.last_addr.into_iter().collect(),
                    state: None,
                });
            }
        }
        out.retain(|d| self.peers.get(&d.id).is_some());
        out.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.id.as_str().cmp(b.id.as_str()))
        });
        out
    }

    fn changed(&self) {
        let body = json!({ "devices": self.devices() });
        for s in self.subscribers.lock().unwrap().iter() {
            let _ = self.events.send(BackendEvent::Custom {
                target: EventTarget::Session(*s),
                t: "hub.devices_changed".into(),
                body: body.clone(),
            });
        }
    }

    /// Unpairs a device at the hub (a controller removing it, or the device
    /// leaving): drops its pin and registry entry and closes its sessions.
    pub fn forget(&self, id: &DeviceId) {
        self.peers.remove(id);
        self.registry.lock().unwrap().remove(id);
        let _ = self.events.send(BackendEvent::Revoked(id.clone()));
        self.changed();
    }

    fn register(&self, caller: &Caller, r: Registration) {
        let device = HubDevice {
            id: caller.peer.id.clone(),
            name: r.name.unwrap_or_else(|| caller.peer.name.clone()),
            kind: r.kind,
            roles: r.roles,
            online: true,
            relay: r.relay,
            last_seen_ms: now_ms(),
            addrs: reachable_addrs(r.addrs, caller.remote),
            state: None,
        };
        self.registry.lock().unwrap().insert(
            caller.peer.id.clone(),
            Entry {
                device,
                session: Some(caller.session),
            },
        );
        self.changed();
    }

    fn relay_open(&self, caller: &Caller, to: DeviceId) -> std::result::Result<Value, ErrorBody> {
        let session = {
            let reg = self.registry.lock().unwrap();
            match reg.get(&to) {
                Some(e) if e.device.online && e.device.relay => e.session,
                _ => None,
            }
        };
        let Some(session) = session else {
            return Err(ErrorBody::new(
                ErrorCode::Unavailable,
                "device not reachable through the hub",
            ));
        };
        let ticket = self.relays.create(&caller.peer.id, &to)?;
        let _ = self.events.send(BackendEvent::Custom {
            target: EventTarget::Session(session),
            t: "hub.relay.incoming".into(),
            body: json!({"relay": ticket.relay, "token": ticket.target_token, "from": caller.peer.id}),
        });
        Ok(json!({"relay": ticket.relay, "token": ticket.controller_token}))
    }
}

impl<B: PlayerBackend> PlayerBackend for HubBackend<B> {
    fn capabilities(&self) -> Vec<String> {
        let mut c = self.player.capabilities();
        c.push(CAPABILITY.into());
        c
    }
    fn state(&self) -> PlayerState {
        self.player.state()
    }
    fn queue_page(&self, offset: usize, limit: usize, budget: usize) -> QueuePage {
        self.player.queue_page(offset, limit, budget)
    }
    fn subscribe(&self) -> broadcast::Receiver<BackendEvent> {
        self.events.subscribe()
    }
    async fn execute(&self, cmd: PlayerCommand) -> std::result::Result<Value, ErrorBody> {
        self.player.execute(cmd).await
    }
    async fn art(&self, key: &str, max_px: u32) -> std::result::Result<Value, ErrorBody> {
        self.player.art(key, max_px).await
    }

    async fn extension(
        &self,
        caller: &Caller,
        t: &str,
        body: Value,
    ) -> std::result::Result<Value, ErrorBody> {
        match t {
            "hub.register" => {
                let r: Registration = serde_json::from_value(body).map_err(bad)?;
                self.register(caller, r);
                Ok(json!({}))
            }
            "hub.state" => {
                #[derive(Deserialize)]
                struct B {
                    state: PlayerState,
                }
                let b: B = serde_json::from_value(body).map_err(bad)?;
                let updated = {
                    let mut reg = self.registry.lock().unwrap();
                    match reg.get_mut(&caller.peer.id) {
                        Some(e) if e.session == Some(caller.session) => {
                            e.device.state = Some(b.state);
                            e.device.last_seen_ms = now_ms();
                            true
                        }
                        _ => false,
                    }
                };
                if !updated {
                    return Err(ErrorBody::new(
                        ErrorCode::BadRequest,
                        "not registered on this session",
                    ));
                }
                self.changed();
                Ok(json!({}))
            }
            "hub.devices" => Ok(json!({ "devices": self.devices() })),
            "hub.subscribe" => {
                self.subscribers.lock().unwrap().insert(caller.session);
                Ok(json!({}))
            }
            "hub.forget" => {
                #[derive(Deserialize)]
                struct B {
                    id: DeviceId,
                }
                let b: B = serde_json::from_value(body).map_err(bad)?;
                self.forget(&b.id);
                Ok(json!({}))
            }
            "hub.relay.open" => {
                #[derive(Deserialize)]
                struct B {
                    to: DeviceId,
                }
                let b: B = serde_json::from_value(body).map_err(bad)?;
                self.relay_open(caller, b.to)
            }
            other => Err(ErrorBody::unsupported(other)),
        }
    }

    fn session_closed(&self, caller: &Caller) {
        self.subscribers.lock().unwrap().remove(&caller.session);
        let went_offline = {
            let mut reg = self.registry.lock().unwrap();
            match reg.get_mut(&caller.peer.id) {
                Some(e) if e.session == Some(caller.session) => {
                    e.session = None;
                    e.device.online = false;
                    e.device.last_seen_ms = now_ms();
                    true
                }
                _ => false,
            }
        };
        if went_offline {
            self.changed();
        }
    }
}

// ---- controller side ------------------------------------------------------

/// The hub's registry.
pub async fn devices(hub: &Session) -> Result<Vec<HubDevice>> {
    #[derive(Deserialize)]
    struct R {
        devices: Vec<HubDevice>,
    }
    let v = hub.request("hub.devices", json!({})).await?;
    Ok(serde_json::from_value::<R>(v)?.devices)
}

/// Asks the hub to unpair `id` (another device, or the caller itself to
/// leave the hub), PROTOCOL.md §16.4a.
pub async fn forget(hub: &Session, id: &DeviceId) -> Result<()> {
    hub.request("hub.forget", json!({ "id": id })).await?;
    Ok(())
}

/// Direct-address hints as other devices can use them. A device that
/// listens on every interface advertises `0.0.0.0:port`; the hub replaces an
/// unspecified (or, for a remote device, loopback) IP with the address the
/// uplink comes from, keeping the advertised port.
pub fn reachable_addrs(addrs: Vec<String>, seen: Option<std::net::SocketAddr>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in addrs {
        let fixed = match (a.parse::<std::net::SocketAddr>(), seen) {
            (Ok(sa), Some(seen))
                if sa.ip().is_unspecified()
                    || (sa.ip().is_loopback() && !seen.ip().is_loopback()) =>
            {
                std::net::SocketAddr::new(seen.ip(), sa.port()).to_string()
            }
            (Ok(sa), None) if sa.ip().is_unspecified() => continue,
            _ => a,
        };
        if !out.contains(&fixed) {
            out.push(fixed);
        }
    }
    out
}

/// Opens a session to `target` through the hub's relay. `hub_addr` is the
/// address the hub session was opened with.
pub async fn connect_via(
    controller: &Controller,
    hub: &Session,
    hub_addr: &str,
    target: &DeviceId,
) -> Result<Session> {
    #[derive(Deserialize)]
    struct R {
        relay: String,
        token: String,
    }
    let v = hub
        .request("hub.relay.open", json!({ "to": target }))
        .await?;
    let r: R = serde_json::from_value(v)?;
    let url = format!("ws://{hub_addr}{}", RelayTicket::path(&r.relay, &r.token));
    let session = controller.connect_url(&url).await?;
    if session.peer_id() != target {
        session.close().await;
        return Err(RemoteError::IdentityMismatch);
    }
    Ok(session)
}

// ---- device side ----------------------------------------------------------

/// What an [`Uplink`] announces.
#[derive(Debug, Clone)]
pub struct UplinkConfig {
    pub hub_addr: String,
    pub registration: Registration,
    /// Minimum interval between `hub.state` updates for position-only changes.
    pub state_interval: Duration,
}

/// Connection status of an uplink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UplinkStatus {
    Connecting,
    Online,
    /// Last error, while waiting to retry.
    Offline(String),
}

/// A running uplink; dropping it disconnects.
#[derive(Debug)]
pub struct Uplink {
    status: watch::Receiver<UplinkStatus>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Uplink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Uplink {
    /// Starts the uplink. `server` (with its backend) accepts relayed sessions
    /// and supplies the state to share; without it the device only registers.
    pub fn start<B: PlayerBackend>(
        controller: Arc<Controller>,
        server: Option<(Arc<PlayerServer<B>>, Arc<B>)>,
        cfg: UplinkConfig,
    ) -> Uplink {
        let (tx, rx) = watch::channel(UplinkStatus::Connecting);
        let task = tokio::spawn(async move {
            let mut backoff = Backoff::default();
            loop {
                let _ = tx.send(UplinkStatus::Connecting);
                match run_uplink(&controller, server.as_ref(), &cfg, &tx).await {
                    Ok(()) => backoff.reset(),
                    Err(e) => {
                        tracing::debug!(error = %e, hub = %cfg.hub_addr, "hub uplink down");
                        let _ = tx.send(UplinkStatus::Offline(e.to_string()));
                    }
                }
                tokio::time::sleep(backoff.next_delay()).await;
            }
        });
        Uplink { status: rx, task }
    }

    pub fn status(&self) -> UplinkStatus {
        self.status.borrow().clone()
    }

    /// Waits for the next status change.
    pub async fn changed(&mut self) -> UplinkStatus {
        let _ = self.status.changed().await;
        self.status.borrow().clone()
    }
}

async fn run_uplink<B: PlayerBackend>(
    controller: &Controller,
    server: Option<&(Arc<PlayerServer<B>>, Arc<B>)>,
    cfg: &UplinkConfig,
    status: &watch::Sender<UplinkStatus>,
) -> Result<()> {
    let mut hub = controller.connect(&cfg.hub_addr).await?;
    if !hub.welcome().has(CAPABILITY) {
        hub.close().await;
        return Err(RemoteError::Protocol("peer is not a hub".into()));
    }
    hub.request("hub.register", serde_json::to_value(&cfg.registration)?)
        .await?;
    let mut local = match server {
        Some((_, b)) => {
            hub.request("hub.state", json!({ "state": b.state() }))
                .await?;
            Some(b.subscribe())
        }
        None => None,
    };
    let _ = status.send(UplinkStatus::Online);
    let mut dirty = false;
    let mut tick = tokio::time::interval(cfg.state_interval);
    loop {
        let local_ev = async {
            match local.as_mut() {
                Some(rx) => Some(rx.recv().await),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            ev = hub.next_event() => {
                let Some(ev) = ev else { return Err(RemoteError::Closed(None)) };
                if ev.t == "hub.relay.incoming"
                    && let Some((srv, _)) = server
                {
                    let relay = ev.b["relay"].as_str().unwrap_or_default();
                    let token = ev.b["token"].as_str().unwrap_or_default();
                    let url = format!("ws://{}{}", cfg.hub_addr, RelayTicket::path(relay, token));
                    if let Err(e) = srv.serve_outbound(&url).await {
                        tracing::warn!(error = %e, "cannot join relay");
                    }
                }
            }
            ev = local_ev => match ev {
                Some(Ok(BackendEvent::State(sc))) => {
                    // Track, playback, volume and mode changes go out at once;
                    // anything else (position anchors) at the tick.
                    if sc.set.keys().any(|k| k != "position") {
                        if let Some((_, b)) = server {
                            hub.request("hub.state", json!({ "state": b.state() })).await?;
                        }
                        dirty = false;
                    } else {
                        dirty = true;
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(broadcast::error::RecvError::Lagged(_))) => dirty = true,
                Some(Err(broadcast::error::RecvError::Closed)) | None => local = None,
            },
            _ = tick.tick() => {
                if dirty && let Some((_, b)) = server {
                    hub.request("hub.state", json!({ "state": b.state() })).await?;
                    dirty = false;
                }
            }
        }
        if hub.is_closed() {
            return Err(RemoteError::Closed(None));
        }
    }
}

/// The `ws://` URL of a player's main endpoint.
pub fn endpoint_url(addr: &str) -> String {
    format!("ws://{addr}{WS_PATH}")
}

#[cfg(test)]
mod tests {
    use super::reachable_addrs;

    #[test]
    fn advertised_addresses_become_reachable() {
        let seen = Some("192.168.178.20:51234".parse().unwrap());
        assert_eq!(
            reachable_addrs(vec!["0.0.0.0:47130".into()], seen),
            ["192.168.178.20:47130"]
        );
        assert_eq!(
            reachable_addrs(
                vec!["127.0.0.1:47130".into(), "10.0.0.5:47130".into()],
                seen
            ),
            ["192.168.178.20:47130", "10.0.0.5:47130"]
        );
        let local = Some("127.0.0.1:40000".parse().unwrap());
        assert_eq!(
            reachable_addrs(vec!["127.0.0.1:47130".into()], local),
            ["127.0.0.1:47130"],
            "a device on the hub's own machine keeps loopback"
        );
        assert!(reachable_addrs(vec!["0.0.0.0:1".into()], None).is_empty());
        assert_eq!(
            reachable_addrs(vec!["phone.lan:47130".into()], seen),
            ["phone.lan:47130"]
        );
    }
}
