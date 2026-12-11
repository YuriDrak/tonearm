//! Remote control for the app (PROTOCOL.md, ARCHITECTURE.md §12).
//!
//! [`RemoteService`] owns this device's identity and pinned peers, serves the
//! local [`Player`] to other devices, keeps an uplink to the home hub, and
//! opens [`RemoteControl`]s to other players, directly or through the hub's
//! relay. Its methods block; call them from worker threads, never from the
//! service's own runtime.

use crate::player::Player;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::broadcast;
use tonearm_remote::client::{Backoff, Controller, Session};
use tonearm_remote::hub::{self, HubDevice, Registration, Uplink, UplinkConfig, UplinkStatus};
use tonearm_remote::model::{DeviceKind, NewItem, PlayerState, QueueItem, Role};
use tonearm_remote::replica::{Apply, PlayerMirror};
use tonearm_remote::request::PlayerCommand;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::store::{FilePeerStore, load_identity};
use tonearm_remote::trust::PeerStore;
use tonearm_remote::{DeviceId, Identity, RemoteError};

/// Saved remote settings (`remote.json` in the data folder).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteConfig {
    /// Name shown to other devices.
    pub name: String,
    pub kind: DeviceKind,
    /// TCP port of this device's endpoint; 0 picks a free one.
    pub port: u16,
    /// Advertise and browse on the LAN (mDNS).
    pub discovery: bool,
    /// The hub's `host:port`, once paired with one.
    pub hub: Option<String>,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        RemoteConfig {
            name: hostname(),
            kind: DeviceKind::Desktop,
            port: tonearm_remote::DEFAULT_PORT,
            discovery: true,
            hub: None,
        }
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "Tonearm".into())
}

#[derive(Debug, thiserror::Error)]
pub enum RemoteServiceError {
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

type Result<T, E = RemoteServiceError> = std::result::Result<T, E>;

/// A device as shown in the device list.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteDevice {
    pub id: Option<DeviceId>,
    pub name: String,
    pub kind: DeviceKind,
    /// Pinned (paired) with this device.
    pub paired: bool,
    pub is_hub: bool,
    /// Online at the hub, or seen on the LAN.
    pub online: bool,
    /// Last known direct address.
    pub addr: Option<String>,
    /// Last state shared through the hub.
    pub state: Option<PlayerState>,
    /// Listed in the hub's registry (can be removed from the hub).
    pub in_hub: bool,
}

/// Change notifications for UIs.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteEvent {
    DevicesChanged,
    HubStatus(Option<UplinkStatus>),
}

struct Shared {
    hub_devices: Mutex<Vec<HubDevice>>,
    nearby: Mutex<HashMap<String, tonearm_remote::discovery::DiscoveredDevice>>,
    hub_session: Mutex<Option<Arc<Session>>>,
    events: broadcast::Sender<RemoteEvent>,
}

/// See module docs.
pub struct RemoteService {
    rt: tokio::runtime::Runtime,
    identity: Identity,
    peers: Arc<FilePeerStore>,
    controller: Arc<Controller>,
    server: Arc<PlayerServer<Player>>,
    player: Arc<Player>,
    cfg: Mutex<RemoteConfig>,
    cfg_path: PathBuf,
    shared: Arc<Shared>,
    uplink: Mutex<Option<Uplink>>,
    hub_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    _advert: Option<tonearm_remote::discovery::Advertisement>,
    _browse: Option<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for RemoteService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteService")
            .field("id", &self.identity.device_id())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl RemoteService {
    /// Starts serving `player` and, if configured, the hub uplink.
    pub fn start(
        player: Arc<Player>,
        data_dir: &Path,
        overrides: Option<RemoteConfig>,
    ) -> Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let cfg_path = data_dir.join("remote.json");
        let cfg: RemoteConfig = match overrides {
            Some(c) => c,
            None => std::fs::read(&cfg_path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
        };
        let identity = load_identity(&data_dir.join("remote-identity"))?;
        let peers = Arc::new(FilePeerStore::open(data_dir.join("remote-peers.json")));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tonearm-remote")
            .enable_all()
            .build()?;
        let mut scfg = ServerConfig::new(identity.clone(), cfg.name.clone());
        scfg.kind = cfg.kind;
        scfg.roles = vec![Role::Player, Role::Controller];
        scfg.bind = std::net::SocketAddr::from(([0, 0, 0, 0], cfg.port));
        let server = match rt.block_on(PlayerServer::start(
            scfg.clone(),
            player.clone(),
            peers.clone(),
        )) {
            Ok(s) => s,
            // The default port is taken (another instance): use any free port.
            Err(e) if cfg.port != 0 => {
                tracing::warn!(error = %e, port = cfg.port, "remote port busy; using a free port");
                scfg.bind.set_port(0);
                rt.block_on(PlayerServer::start(scfg, player.clone(), peers.clone()))?
            }
            Err(e) => return Err(e.into()),
        };
        let server = Arc::new(server);
        let controller = Arc::new(Controller::new(
            identity.clone(),
            cfg.name.clone(),
            peers.clone(),
        ));
        let shared = Arc::new(Shared {
            hub_devices: Mutex::new(Vec::new()),
            nearby: Mutex::new(HashMap::new()),
            hub_session: Mutex::new(None),
            events: broadcast::channel(64).0,
        });

        let (advert, browse) = if cfg.discovery {
            let _g = rt.enter();
            let advert =
                tonearm_remote::discovery::advertise(tonearm_remote::discovery::AdvertiseInfo {
                    id: identity.device_id(),
                    name: cfg.name.clone(),
                    port: server.local_addr().port(),
                    player: true,
                    controller: true,
                    hub: false,
                    pairing_open: false,
                })
                .map_err(|e| tracing::warn!(error = %e, "mDNS advertise failed"))
                .ok();
            let browse = tonearm_remote::discovery::browse()
                .map_err(|e| tracing::warn!(error = %e, "mDNS browse failed"))
                .ok()
                .map(|b| {
                    let shared = shared.clone();
                    let me = identity.device_id();
                    rt.spawn(async move {
                        use tonearm_remote::discovery::DiscoveryEvent;
                        while let Some(ev) = b.next().await {
                            match ev {
                                DiscoveryEvent::Found(d) if d.id.as_ref() != Some(&me) => {
                                    lock(&shared.nearby).insert(d.fullname.clone(), d);
                                }
                                DiscoveryEvent::Lost { fullname } => {
                                    lock(&shared.nearby).remove(&fullname);
                                }
                                _ => continue,
                            }
                            let _ = shared.events.send(RemoteEvent::DevicesChanged);
                        }
                    })
                });
            (advert, browse)
        } else {
            (None, None)
        };

        let svc = RemoteService {
            rt,
            identity,
            peers,
            controller,
            server,
            player,
            cfg: Mutex::new(cfg),
            cfg_path,
            shared,
            uplink: Mutex::new(None),
            hub_task: Mutex::new(None),
            _advert: advert,
            _browse: browse,
        };
        svc.connect_hub();
        tracing::info!(id = %svc.device_id(), port = svc.port(), "remote control ready");
        Ok(svc)
    }

    pub fn device_id(&self) -> DeviceId {
        self.identity.device_id()
    }

    pub fn name(&self) -> String {
        lock(&self.cfg).name.clone()
    }

    pub fn port(&self) -> u16 {
        self.server.local_addr().port()
    }

    pub fn config(&self) -> RemoteConfig {
        lock(&self.cfg).clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RemoteEvent> {
        self.shared.events.subscribe()
    }

    fn save_config(&self) {
        let cfg = lock(&self.cfg).clone();
        if let Ok(b) = serde_json::to_vec_pretty(&cfg)
            && let Err(e) = std::fs::write(&self.cfg_path, b)
        {
            tracing::warn!(error = %e, "cannot save remote settings");
        }
    }

    /// Lets other devices pair with this one for two minutes. Returns the code to show.
    pub fn open_pairing(&self) -> String {
        self.server.open_pairing_window(Duration::from_secs(120))
    }

    /// Pairs with the device at `addr` using the code it shows. A hub becomes this device's hub.
    pub fn pair(&self, addr: &str, code: &str) -> Result<RemoteDevice> {
        let session = self.rt.block_on(self.controller.pair(addr, code))?;
        let is_hub = session.welcome().has(hub::CAPABILITY);
        let dev = RemoteDevice {
            id: Some(session.peer_id().clone()),
            name: session.welcome().device.name.clone(),
            kind: session.welcome().device.kind,
            paired: true,
            is_hub,
            online: true,
            addr: Some(addr.to_owned()),
            state: None,
            in_hub: false,
        };
        self.rt.block_on(session.close());
        if is_hub {
            self.set_hub(Some(addr.to_owned()));
        }
        let _ = self.shared.events.send(RemoteEvent::DevicesChanged);
        Ok(dev)
    }

    /// Unpairs a device (and stops using it as hub). Forgetting the hub
    /// first tells it to drop this device, so the home list stays clean.
    pub fn forget(&self, id: &DeviceId) {
        let hub_addr = lock(&self.cfg).hub.clone();
        let is_hub = self
            .peers
            .get(id)
            .is_some_and(|p| p.last_addr.is_some() && p.last_addr == hub_addr);
        if is_hub && let Some(s) = lock(&self.shared.hub_session).clone() {
            let me = self.identity.device_id();
            let _ = self.rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(3), hub::forget(&s, &me)).await
            });
        }
        self.peers.remove(id);
        if let Some(addr) = hub_addr
            && self
                .peers
                .list()
                .iter()
                .all(|p| p.last_addr.as_deref() != Some(&addr))
        {
            self.set_hub(None);
        }
        let _ = self.shared.events.send(RemoteEvent::DevicesChanged);
    }

    /// Sends this device's servers to another of the owner's devices
    /// (PROTOCOL.md §17); returns that device's name. The session is end-to-end
    /// encrypted and the device must be paired.
    pub fn share_sources(&self, id: &DeviceId, sources: &[crate::SharedSource]) -> Result<String> {
        if sources.is_empty() {
            return Err(RemoteServiceError::Other(
                "no Navidrome or Jellyfin server to share".into(),
            ));
        }
        let c = self.control(id)?;
        if !c.has("sources.share") {
            return Err(RemoteServiceError::Other(format!(
                "{} cannot receive servers (update it)",
                c.name()
            )));
        }
        c.request("sources.share", serde_json::json!({ "sources": sources }))?;
        Ok(c.name())
    }

    /// Removes another device from the hub: it disappears from every
    /// device's list and must pair with the hub again to come back.
    pub fn remove_from_hub(&self, id: &DeviceId) -> Result<(), RemoteServiceError> {
        let s = lock(&self.shared.hub_session)
            .clone()
            .ok_or_else(|| RemoteServiceError::Other("not connected to a hub".into()))?;
        self.rt.block_on(hub::forget(&s, id))?;
        Ok(())
    }

    /// Uses `addr` as hub (or none) and reconnects.
    pub fn set_hub(&self, addr: Option<String>) {
        lock(&self.cfg).hub = addr;
        self.save_config();
        self.connect_hub();
    }

    pub fn hub_status(&self) -> Option<UplinkStatus> {
        lock(&self.uplink).as_ref().map(Uplink::status)
    }

    fn connect_hub(&self) {
        *lock(&self.uplink) = None;
        if let Some(t) = lock(&self.hub_task).take() {
            t.abort();
        }
        *lock(&self.shared.hub_session) = None;
        lock(&self.shared.hub_devices).clear();
        let cfg = lock(&self.cfg).clone();
        let Some(hub_addr) = cfg.hub.clone() else {
            let _ = self.shared.events.send(RemoteEvent::HubStatus(None));
            return;
        };
        let _g = self.rt.enter();
        let uplink = Uplink::start(
            self.controller.clone(),
            Some((self.server.clone(), self.player.clone())),
            UplinkConfig {
                hub_addr: hub_addr.clone(),
                registration: Registration {
                    name: Some(cfg.name.clone()),
                    kind: cfg.kind,
                    roles: vec![Role::Player, Role::Controller],
                    relay: true,
                    addrs: vec![format!("{}", self.server.local_addr())],
                },
                state_interval: Duration::from_secs(1),
            },
        );
        *lock(&self.uplink) = Some(uplink);
        // A second session follows the registry and opens relays.
        let controller = self.controller.clone();
        let shared = self.shared.clone();
        *lock(&self.hub_task) = Some(self.rt.spawn(async move {
            let mut backoff = Backoff::default();
            loop {
                match follow_registry(&controller, &hub_addr, &shared).await {
                    Ok(()) => backoff.reset(),
                    Err(e) => tracing::debug!(error = %e, "hub registry session down"),
                }
                *lock(&shared.hub_session) = None;
                let _ = shared.events.send(RemoteEvent::DevicesChanged);
                tokio::time::sleep(backoff.next_delay()).await;
            }
        }));
    }

    /// Paired devices, the hub's registry and LAN discoveries, merged.
    pub fn devices(&self) -> Vec<RemoteDevice> {
        let me = self.device_id();
        let hub_addr = lock(&self.cfg).hub.clone();
        let mut out: Vec<RemoteDevice> = Vec::new();
        for p in self.peers.list() {
            out.push(RemoteDevice {
                id: Some(p.id.clone()),
                name: p.name.clone(),
                kind: DeviceKind::Other,
                paired: true,
                is_hub: hub_addr.is_some() && p.last_addr == hub_addr,
                online: false,
                addr: p.last_addr.clone(),
                state: None,
                in_hub: false,
            });
        }
        for d in lock(&self.shared.hub_devices).iter().filter(|d| d.id != me) {
            match out.iter_mut().find(|o| o.id.as_ref() == Some(&d.id)) {
                Some(o) => {
                    o.name = d.name.clone();
                    o.kind = d.kind;
                    o.online |= d.online;
                    o.state = d.state.clone();
                    o.in_hub = true;
                    if o.addr.is_none() {
                        o.addr = d.addrs.first().cloned();
                    }
                }
                None => out.push(RemoteDevice {
                    id: Some(d.id.clone()),
                    name: d.name.clone(),
                    kind: d.kind,
                    paired: false,
                    is_hub: false,
                    online: d.online,
                    addr: d.addrs.first().cloned(),
                    state: d.state.clone(),
                    in_hub: true,
                }),
            }
        }
        for d in lock(&self.shared.nearby).values() {
            let existing =
                d.id.as_ref()
                    .and_then(|id| out.iter_mut().find(|o| o.id.as_ref() == Some(id)));
            match existing {
                Some(o) => {
                    o.online = true;
                    o.addr = d.addr().or(o.addr.take());
                    o.is_hub |= d.hub;
                }
                None => out.push(RemoteDevice {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    kind: DeviceKind::Other,
                    paired: false,
                    is_hub: d.hub,
                    online: true,
                    addr: d.addr(),
                    state: None,
                    in_hub: false,
                }),
            }
        }
        if hub_addr.is_some() && lock(&self.shared.hub_session).is_some() {
            for o in out.iter_mut().filter(|o| o.is_hub) {
                o.online = true;
            }
        }
        out.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.cmp(&b.name)));
        out
    }

    /// Opens a control session to a paired player: directly when it answers,
    /// otherwise through the hub's relay.
    pub fn control(&self, id: &DeviceId) -> Result<Arc<RemoteControl>> {
        let addr = self
            .devices()
            .into_iter()
            .find(|d| d.id.as_ref() == Some(id))
            .and_then(|d| d.addr);
        let direct = async {
            match &addr {
                Some(a) => tokio::time::timeout(Duration::from_secs(3), self.controller.connect(a))
                    .await
                    .map_err(|_| RemoteError::Timeout)
                    .and_then(|r| r),
                None => Err(RemoteError::Rejected("no address".into())),
            }
        };
        let session = match self.rt.block_on(direct) {
            Ok(s) if s.peer_id() == id => s,
            other => {
                if let Ok(s) = other {
                    self.rt.block_on(s.close());
                }
                return self.control_via_hub(id);
            }
        };
        RemoteControl::start(&self.rt, session).map(Arc::new)
    }

    /// Opens a control session through the hub's relay only.
    pub fn control_via_hub(&self, id: &DeviceId) -> Result<Arc<RemoteControl>> {
        let hub = lock(&self.shared.hub_session).clone();
        let hub_addr = lock(&self.cfg).hub.clone();
        let session = match (hub, hub_addr) {
            (Some(h), Some(a)) => {
                self.rt
                    .block_on(hub::connect_via(&self.controller, &h, &a, id))?
            }
            _ => return Err(RemoteServiceError::Other("device is not reachable".into())),
        };
        RemoteControl::start(&self.rt, session).map(Arc::new)
    }

    /// True once the registry session to the hub is up.
    pub fn hub_connected(&self) -> bool {
        lock(&self.shared.hub_session).is_some()
    }

    /// Moves playback from this device to `to`: its queue, current item and position.
    pub fn play_there(&self, to: &RemoteControl) -> Result<()> {
        let state = self.player.snapshot();
        let items: Vec<NewItem> = self
            .player
            .queue_items()
            .iter()
            .map(QueueItem::to_new_item)
            .collect();
        if items.is_empty() {
            return Err(RemoteServiceError::Other("nothing to move".into()));
        }
        let start = state.current.as_ref().map_or(0, |c| c.index);
        let pos = self.player.position_ms();
        to.load(items, start, pos, true)?;
        let _ = self.player.command(PlayerCommand::Pause);
        Ok(())
    }

    /// Moves playback from `from` to this device.
    pub fn play_here(&self, from: &RemoteControl) -> Result<()> {
        let state = from
            .state()
            .ok_or_else(|| RemoteServiceError::Other("no state yet".into()))?;
        let items: Vec<NewItem> = from.queue().iter().map(QueueItem::to_new_item).collect();
        if items.is_empty() {
            return Err(RemoteServiceError::Other("nothing to move".into()));
        }
        let start = state.current.as_ref().map_or(0, |c| c.index);
        let pos = from.position_ms();
        self.player
            .command(PlayerCommand::QueueReplace {
                items,
                start_index: start,
                position_ms: pos,
                play: true,
            })
            .map_err(|e| RemoteServiceError::Other(e.message))?;
        let _ = from.command(PlayerCommand::Pause);
        Ok(())
    }

    /// Stops all remote activity.
    pub fn shutdown(self) {
        *lock(&self.uplink) = None;
        if let Some(t) = lock(&self.hub_task).take() {
            t.abort();
        }
        if let Ok(server) = Arc::try_unwrap(self.server) {
            self.rt.block_on(server.shutdown());
        }
        self.rt.shutdown_timeout(Duration::from_secs(1));
    }
}

async fn follow_registry(
    controller: &Controller,
    hub_addr: &str,
    shared: &Shared,
) -> Result<(), RemoteError> {
    let mut session = controller.connect(hub_addr).await?;
    let mut events = session.take_events();
    let session = Arc::new(session);
    session.request("hub.subscribe", json!({})).await?;
    *lock(&shared.hub_devices) = hub::devices(&session).await?;
    *lock(&shared.hub_session) = Some(session.clone());
    let _ = shared.events.send(RemoteEvent::DevicesChanged);
    while let Some(ev) = events.recv().await {
        if ev.t == "hub.devices_changed"
            && let Ok(d) = serde_json::from_value::<Vec<HubDevice>>(ev.b["devices"].clone())
        {
            *lock(&shared.hub_devices) = d;
            let _ = shared.events.send(RemoteEvent::DevicesChanged);
        }
    }
    Err(RemoteError::Closed(None))
}

/// A command waiting in a [`RemoteControl`]'s outbox.
struct Outgoing {
    cmd: PlayerCommand,
    done: Option<Box<dyn FnOnce(Result<serde_json::Value>) + Send>>,
}

/// A live control session to another player, with a mirror of its state and queue.
///
/// The controlled player owns its queue and playback; this only sends it
/// commands and mirrors what it reports. Commands go through one ordered
/// outbox, so a burst (a seek-bar drag, quick skips) arrives in order even
/// when callers are on different threads; pending seeks and volume changes
/// collapse to the latest one, and a seek shows in the mirror at once.
pub struct RemoteControl {
    handle: tokio::runtime::Handle,
    session: Arc<Session>,
    mirror: Arc<Mutex<PlayerMirror>>,
    changes: broadcast::Sender<()>,
    outbox: tokio::sync::mpsc::UnboundedSender<Outgoing>,
    task: tokio::task::JoinHandle<()>,
    sender: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for RemoteControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteControl")
            .field("peer", self.session.peer_id())
            .finish_non_exhaustive()
    }
}

impl Drop for RemoteControl {
    fn drop(&mut self) {
        self.task.abort();
        self.sender.abort();
    }
}

/// Drops commands made obsolete by a later one in the same batch: only the
/// last absolute seek and the last absolute volume of a run are sent.
fn coalesce(batch: Vec<Outgoing>) -> Vec<Outgoing> {
    let mut out: Vec<Outgoing> = Vec::with_capacity(batch.len());
    for o in batch {
        let replaces = |prev: &PlayerCommand| {
            matches!(
                (prev, &o.cmd),
                (
                    PlayerCommand::Seek {
                        position_ms: Some(_),
                        ..
                    },
                    PlayerCommand::Seek {
                        position_ms: Some(_),
                        ..
                    },
                ) | (
                    PlayerCommand::SetVolume {
                        volume: Some(_),
                        ..
                    },
                    PlayerCommand::SetVolume {
                        volume: Some(_),
                        ..
                    },
                )
            )
        };
        match out.last_mut() {
            Some(prev) if prev.done.is_none() && o.done.is_none() && replaces(&prev.cmd) => {
                *prev = o;
            }
            _ => out.push(o),
        }
    }
    out
}

impl RemoteControl {
    fn start(rt: &tokio::runtime::Runtime, mut session: Session) -> Result<Self> {
        let mut events = session.take_events();
        let session = Arc::new(session);
        let mirror = Arc::new(Mutex::new(PlayerMirror::default()));
        {
            let mut m = PlayerMirror::default();
            rt.block_on(m.subscribe(&session))?;
            *lock(&mirror) = m;
        }
        let (changes, _) = broadcast::channel(64);
        let (outbox, mut queue) = tokio::sync::mpsc::unbounded_channel::<Outgoing>();
        let sender = {
            let (session, mirror, changes) = (session.clone(), mirror.clone(), changes.clone());
            rt.spawn(async move {
                while let Some(first) = queue.recv().await {
                    let mut batch = vec![first];
                    while let Ok(more) = queue.try_recv() {
                        batch.push(more);
                    }
                    for o in coalesce(batch) {
                        let r = session.command(&o.cmd).await.map_err(Into::into);
                        if let Err(e) = &r {
                            tracing::warn!(error = %e, "remote command failed");
                            // Undo optimistic changes: ask for the real state.
                            let mut m = PlayerMirror::default();
                            if m.subscribe(&session).await.is_ok() {
                                *lock(&mirror) = m;
                                let _ = changes.send(());
                            }
                        }
                        if let Some(done) = o.done {
                            done(r);
                        }
                    }
                }
            })
        };
        let task = {
            let (session, mirror, changes) = (session.clone(), mirror.clone(), changes.clone());
            rt.spawn(async move {
                while let Some(ev) = events.recv().await {
                    let r = lock(&mirror).on_event(&ev);
                    if r == Apply::Resync {
                        let mut m = PlayerMirror::default();
                        if m.subscribe(&session).await.is_ok() {
                            *lock(&mirror) = m;
                        }
                    }
                    let _ = changes.send(());
                }
                let _ = changes.send(());
            })
        };
        Ok(RemoteControl {
            handle: rt.handle().clone(),
            session,
            mirror,
            changes,
            outbox,
            task,
            sender,
        })
    }

    pub fn device_id(&self) -> DeviceId {
        self.session.peer_id().clone()
    }

    pub fn name(&self) -> String {
        self.session.welcome().device.name.clone()
    }

    pub fn is_alive(&self) -> bool {
        !self.session.is_closed() && !self.task.is_finished()
    }

    /// Notified on every state or queue change (and when the session ends).
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.changes.subscribe()
    }

    pub fn state(&self) -> Option<PlayerState> {
        lock(&self.mirror).state.state().cloned()
    }

    pub fn queue(&self) -> Vec<QueueItem> {
        lock(&self.mirror).queue.items().to_vec()
    }

    /// The player's current position, extrapolated with the clock offset.
    pub fn position_ms(&self) -> u64 {
        let Some(s) = self.state() else { return 0 };
        let dur = s.current.as_ref().and_then(|c| c.item.meta.duration_ms);
        s.position.position_at(self.session.player_now_ms(), dur)
    }

    /// Sends `cmd` and waits for the player's answer (blocking; keeps the
    /// order with [`send`](Self::send)).
    pub fn command(&self, cmd: PlayerCommand) -> Result<serde_json::Value> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.enqueue(
            cmd,
            Some(Box::new(move |r| {
                let _ = tx.send(r);
            })),
        );
        rx.recv()
            .unwrap_or_else(|_| Err(RemoteServiceError::Other("remote control closed".into())))
    }

    /// An app-level request (e.g. `sources.share`), waiting for the answer.
    pub fn request(&self, t: &str, body: serde_json::Value) -> Result<serde_json::Value> {
        Ok(self.handle.block_on(self.session.request(t, body))?)
    }

    /// Whether the other device accepts `capability` (e.g. `sources.share`).
    pub fn has(&self, capability: &str) -> bool {
        self.session.welcome().has(capability)
    }

    /// Queues `cmd` without waiting; `done` (if any) gets the answer on a
    /// background thread. Commands are sent in call order.
    pub fn send(
        &self,
        cmd: PlayerCommand,
        done: Option<Box<dyn FnOnce(Result<serde_json::Value>) + Send>>,
    ) {
        self.enqueue(cmd, done);
    }

    fn enqueue(
        &self,
        cmd: PlayerCommand,
        done: Option<Box<dyn FnOnce(Result<serde_json::Value>) + Send>>,
    ) {
        self.optimistic(&cmd);
        if let Err(e) = self.outbox.send(Outgoing { cmd, done })
            && let Some(done) = e.0.done
        {
            done(Err(RemoteServiceError::Other(
                "remote control closed".into(),
            )));
        }
    }

    /// Shows a seek or volume change in the mirror before the player confirms
    /// it, so the controller's UI does not jump back. The player's next state
    /// event replaces it (a failed command triggers a full resync).
    fn optimistic(&self, cmd: &PlayerCommand) {
        let now = self.session.player_now_ms();
        let changed = {
            let mut m = lock(&self.mirror);
            let Some(mut s) = m.state.state().cloned() else {
                return;
            };
            let dur = s.current.as_ref().and_then(|c| c.item.meta.duration_ms);
            match cmd {
                PlayerCommand::Seek {
                    position_ms,
                    delta_ms,
                } => {
                    let cur = s.position.position_at(now, dur) as i64;
                    let to = match (position_ms, delta_ms) {
                        (Some(p), _) => *p as i64,
                        (None, Some(d)) => cur + d,
                        (None, None) => return,
                    };
                    let to = to.max(0) as u64;
                    s.position.ms = dur.map_or(to, |d| to.min(d));
                    s.position.at_ms = now;
                }
                PlayerCommand::SetVolume {
                    volume: Some(v), ..
                } => s.volume = v.clamp(0.0, 1.0),
                _ => return,
            }
            m.state.set(s);
            true
        };
        if changed {
            let _ = self.changes.send(());
        }
    }

    /// Replaces the remote queue with `items` (in chunks) and starts at `start`.
    pub fn load(
        &self,
        items: Vec<NewItem>,
        start: usize,
        position_ms: u64,
        play: bool,
    ) -> Result<()> {
        const CHUNK: usize = 100;
        let first: Vec<NewItem> = items.iter().take(CHUNK).cloned().collect();
        let first_start = if start < first.len() { start } else { 0 };
        self.command(PlayerCommand::QueueReplace {
            items: first,
            start_index: first_start,
            position_ms: if start < CHUNK { position_ms } else { 0 },
            play: play && start < CHUNK,
        })?;
        for chunk in items[CHUNK.min(items.len())..].chunks(CHUNK) {
            self.command(PlayerCommand::QueueInsert {
                at: tonearm_remote::model::InsertAt::Named(
                    tonearm_remote::model::NamedPosition::End,
                ),
                items: chunk.to_vec(),
                if_version: None,
            })?;
        }
        if start >= CHUNK {
            self.command(PlayerCommand::Start {
                index: start,
                position_ms,
            })?;
            if !play {
                self.command(PlayerCommand::Pause)?;
            }
        }
        Ok(())
    }
}
