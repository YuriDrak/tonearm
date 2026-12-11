//! Player endpoint: accepts controller connections, authenticates them and
//! serves the backend's state (PROTOCOL.md §4–§10).

use crate::backend::{BackendEvent, Caller, EventTarget, PlayerBackend};
use crate::error::{RemoteError, Result};
use crate::frame::{self, HandshakeKind, Io, Secure};
use crate::id::{DeviceId, Identity};
use crate::model::{DeviceInfo, DeviceKind, QueueOp, Role};
use crate::pairing::{self, PairingWindow};
use crate::request::{PlayerCommand, Request, SourceAction, TransferRole};
use crate::trust::{Grant, PeerRecord, PeerStore};
use crate::wire::{
    Envelope, ErrorBody, ErrorCode, Hello, HelloMode, HelloReply, Kind, MAX_HELLO_FRAME,
    MAX_NOISE_FRAME, PAGE_BUDGET, close, negotiate_version,
};
use crate::{PROTO_NAME, SUPPORTED_VERSIONS, WS_PATH, now_ms};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::server::{
    ErrorResponse, Request as HttpRequest, Response,
};
use tokio_tungstenite::tungstenite::http::StatusCode;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PENDING_HANDSHAKES: usize = 4;
const TRANSFER_FREEZE: Duration = Duration::from_secs(30);

/// Static configuration of a player endpoint.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub identity: Identity,
    pub name: String,
    pub kind: DeviceKind,
    pub roles: Vec<Role>,
    pub bind: SocketAddr,
    pub max_sessions: usize,
    /// Close a session after this long without any received frame.
    pub keepalive_timeout: Duration,
    /// Accept relay connections (hubs only, PROTOCOL.md §16.5).
    pub relay: Option<Arc<crate::relay::RelayTable>>,
}

impl ServerConfig {
    pub fn new(identity: Identity, name: impl Into<String>) -> Self {
        ServerConfig {
            identity,
            name: name.into(),
            kind: DeviceKind::Other,
            roles: vec![Role::Player],
            bind: SocketAddr::from(([0, 0, 0, 0], crate::DEFAULT_PORT)),
            max_sessions: 32,
            keepalive_timeout: Duration::from_secs(45),
            relay: None,
        }
    }
}

/// A connected controller, as seen by the player.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSummary {
    pub peer: DeviceId,
    pub name: String,
    pub grant: Grant,
}

struct SessionSlot {
    summary: SessionSummary,
    kill: watch::Sender<Option<u16>>,
}

#[derive(Debug, Clone)]
struct ActiveTransfer {
    id: String,
    role: TransferRole,
    session: u64,
    deadline: Instant,
    replaced: bool,
}

struct Inner<B> {
    cfg: ServerConfig,
    backend: Arc<B>,
    peers: Arc<dyn PeerStore>,
    pairing: Mutex<Option<PairingWindow>>,
    transfer: Mutex<Option<ActiveTransfer>>,
    sessions: Mutex<HashMap<u64, SessionSlot>>,
    next_session: AtomicU64,
    pending_handshakes: AtomicUsize,
    shutdown: watch::Sender<bool>,
}

/// A running player endpoint. Dropping it does not stop it; call [`PlayerServer::shutdown`].
pub struct PlayerServer<B: PlayerBackend> {
    inner: Arc<Inner<B>>,
    local_addr: SocketAddr,
    accept_task: JoinHandle<()>,
}

impl<B: PlayerBackend> std::fmt::Debug for PlayerServer<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerServer")
            .field("local_addr", &self.local_addr)
            .finish_non_exhaustive()
    }
}

impl<B: PlayerBackend> PlayerServer<B> {
    /// Binds and starts accepting connections.
    pub async fn start(
        cfg: ServerConfig,
        backend: Arc<B>,
        peers: Arc<dyn PeerStore>,
    ) -> Result<Self> {
        let listener = TcpListener::bind(cfg.bind).await?;
        let local_addr = listener.local_addr()?;
        let (shutdown, _) = watch::channel(false);
        let inner = Arc::new(Inner {
            cfg,
            backend,
            peers,
            pairing: Mutex::new(None),
            transfer: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            next_session: AtomicU64::new(1),
            pending_handshakes: AtomicUsize::new(0),
            shutdown,
        });
        let accept_task = tokio::spawn(accept_loop(inner.clone(), listener));
        tracing::info!(%local_addr, id = %inner.cfg.identity.device_id(), "remote player listening");
        Ok(PlayerServer {
            inner,
            local_addr,
            accept_task,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serves one session over a connection this player opened itself, e.g. to
    /// a hub relay endpoint (`ws://hub/tonearm/v1/relay/…`, PROTOCOL.md §16.5).
    /// Returns once the WebSocket is open; the session runs in the background.
    pub async fn serve_outbound(&self, url: &str) -> Result<()> {
        let (ws, _) =
            tokio_tungstenite::connect_async_with_config(url, Some(frame::ws_config()), true)
                .await?;
        let inner = self.inner.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_ws(inner, ws, None, None).await {
                tracing::debug!(error = %e, "relayed session ended");
            }
        });
        Ok(())
    }

    pub fn device_id(&self) -> DeviceId {
        self.inner.cfg.identity.device_id()
    }

    /// Opens a pairing window and returns the code to show to the user.
    pub fn open_pairing_window(&self, ttl: Duration) -> String {
        let w = PairingWindow::open(ttl);
        let code = w.code().to_owned();
        *self.inner.pairing.lock().unwrap() = Some(w);
        code
    }

    /// Opens a pairing window with a fixed code (tests, or a code set in a config file).
    pub fn open_pairing_window_with_code(&self, code: &str, ttl: Duration) {
        *self.inner.pairing.lock().unwrap() = Some(PairingWindow::with_code(code, ttl));
    }

    pub fn close_pairing_window(&self) {
        *self.inner.pairing.lock().unwrap() = None;
    }

    pub fn pairing_open(&self) -> bool {
        self.inner
            .pairing
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(PairingWindow::is_open)
    }

    /// Currently connected controllers.
    pub fn sessions(&self) -> Vec<SessionSummary> {
        self.inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .map(|s| s.summary.clone())
            .collect()
    }

    /// Unpairs a peer and closes its sessions (PROTOCOL.md §6.3).
    pub fn revoke(&self, peer: &DeviceId) -> bool {
        let removed = self.inner.peers.remove(peer);
        for slot in self.inner.sessions.lock().unwrap().values() {
            if &slot.summary.peer == peer {
                let _ = slot.kill.send(Some(close::UNKNOWN_PEER));
            }
        }
        removed
    }

    /// Stops accepting and closes every session with code 4009.
    pub async fn shutdown(self) {
        let _ = self.inner.shutdown.send(true);
        for slot in self.inner.sessions.lock().unwrap().values() {
            let _ = slot.kill.send(Some(close::SHUTDOWN));
        }
        let _ = self.accept_task.await;
    }
}

async fn accept_loop<B: PlayerBackend>(inner: Arc<Inner<B>>, listener: TcpListener) {
    let mut stop = inner.shutdown.subscribe();
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((tcp, peer)) => {
                    if inner.pending_handshakes.load(Ordering::SeqCst) >= MAX_PENDING_HANDSHAKES {
                        tracing::warn!(%peer, "too many pending handshakes; dropping");
                        continue;
                    }
                    let inner = inner.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle_connection(inner, tcp).await {
                            tracing::debug!(%peer, error = %e, "connection ended");
                        }
                    });
                }
                Err(e) => tracing::warn!(error = %e, "accept failed"),
            },
            _ = stop.changed() => break,
        }
    }
}

struct PendingGuard<'a>(&'a AtomicUsize);
impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn handle_connection<B: PlayerBackend>(inner: Arc<Inner<B>>, tcp: TcpStream) -> Result<()> {
    let remote = tcp.peer_addr().ok();
    inner.pending_handshakes.fetch_add(1, Ordering::SeqCst);
    let guard = PendingGuard(&inner.pending_handshakes);
    let relay_side: Mutex<Option<(String, usize)>> = Mutex::new(None);
    let check_path =
        |req: &HttpRequest, resp: Response| -> std::result::Result<Response, ErrorResponse> {
            let path = req.uri().path();
            if path == WS_PATH {
                return Ok(resp);
            }
            if let Some(table) = &inner.cfg.relay
                && let Some(side) = table.check(path, req.uri().query())
            {
                *relay_side.lock().unwrap() = Some(side);
                return Ok(resp);
            }
            let mut r = ErrorResponse::new(Some("not found".into()));
            *r.status_mut() = StatusCode::NOT_FOUND;
            Err(r)
        };
    let ws =
        tokio_tungstenite::accept_hdr_async_with_config(tcp, check_path, Some(frame::ws_config()))
            .await?;
    let relay = relay_side.lock().unwrap().take();
    if let (Some((id, side)), Some(table)) = (relay, &inner.cfg.relay) {
        drop(guard);
        table.join(&id, side, ws).await;
        return Ok(());
    }
    serve_ws(inner.clone(), ws, Some(guard), remote).await
}

/// Runs the server side of a session on an established WebSocket, whichever
/// side opened it (a relayed connection is opened by the player itself).
async fn serve_ws<B: PlayerBackend, S: Io>(
    inner: Arc<Inner<B>>,
    mut ws: WebSocketStream<S>,
    guard: Option<PendingGuard<'_>>,
    remote: Option<SocketAddr>,
) -> Result<()> {
    let outcome = tokio::time::timeout(HANDSHAKE_TIMEOUT, prelude(&inner, &mut ws)).await;
    drop(guard);
    let (secure, peer) = match outcome {
        Err(_) => {
            frame::close(&mut ws, close::TIMEOUT, "handshake timeout").await;
            return Err(RemoteError::Timeout);
        }
        Ok(Err((code, e))) => {
            frame::close(&mut ws, code, "").await;
            return Err(e);
        }
        Ok(Ok(v)) => v,
    };
    run_session(inner, ws, secure, peer, remote).await
}

type PreludeError = (u16, RemoteError);

async fn reply<S: Io>(
    ws: &mut WebSocketStream<S>,
    r: &HelloReply,
) -> std::result::Result<(), PreludeError> {
    let bytes = serde_json::to_vec(r).map_err(|e| (close::PROTOCOL_ERROR, e.into()))?;
    frame::send_raw(ws, bytes)
        .await
        .map_err(|e| (close::PROTOCOL_ERROR, e))
}

/// Phase A + B: hello, optional PAKE, Noise. Returns the channel and the authenticated peer.
async fn prelude<B: PlayerBackend, S: Io>(
    inner: &Inner<B>,
    ws: &mut WebSocketStream<S>,
) -> std::result::Result<(Secure, PeerRecord), PreludeError> {
    let proto_err = |e: RemoteError| (close::PROTOCOL_ERROR, e);
    let raw = frame::recv_raw(ws, MAX_HELLO_FRAME)
        .await
        .map_err(proto_err)?;
    let hello: Hello = serde_json::from_slice(&raw).map_err(|e| proto_err(e.into()))?;
    let base_reply = HelloReply {
        proto: PROTO_NAME.into(),
        ..Default::default()
    };
    if hello.proto != PROTO_NAME {
        return Err(proto_err(RemoteError::Protocol(format!(
            "unknown proto {}",
            hello.proto
        ))));
    }
    let Some(version) = negotiate_version(SUPPORTED_VERSIONS, &hello.versions) else {
        let r = HelloReply {
            error: Some("version_mismatch".into()),
            versions: Some(SUPPORTED_VERSIONS.to_vec()),
            ..base_reply
        };
        reply(ws, &r).await?;
        return Err((
            close::VERSION_MISMATCH,
            RemoteError::VersionMismatch(hello.versions),
        ));
    };
    let reject = |error: &str| HelloReply {
        error: Some(error.into()),
        ..base_reply.clone()
    };
    if inner.sessions.lock().unwrap().len() >= inner.cfg.max_sessions {
        reply(ws, &reject("busy")).await?;
        return Err((close::NORMAL, RemoteError::Rejected("busy".into())));
    }
    let pair_code = match hello.mode {
        HelloMode::Session => None,
        HelloMode::Pair => {
            if hello.pake.as_deref().is_some_and(|p| p != "spake2") {
                reply(ws, &reject("unsupported")).await?;
                return Err(proto_err(RemoteError::Rejected("unsupported pake".into())));
            }
            let code = inner
                .pairing
                .lock()
                .unwrap()
                .as_ref()
                .filter(|w| w.is_open())
                .map(|w| w.code().to_owned());
            match code {
                Some(c) => Some(c),
                None => {
                    reply(ws, &reject("pairing_closed")).await?;
                    return Err((close::PAIRING_CLOSED, RemoteError::PairingFailed));
                }
            }
        }
    };
    let me = &inner.cfg.identity;
    let ok = HelloReply {
        version: Some(version),
        id: Some(me.device_id()),
        name: Some(inner.cfg.name.clone()),
        ..base_reply.clone()
    };
    reply(ws, &ok).await?;

    let claimed = hello.id.clone();
    match pair_code {
        Some(code) => {
            let fail = |e: RemoteError| {
                let mut w = inner.pairing.lock().unwrap();
                if let Some(win) = w.as_mut()
                    && !win.fail()
                {
                    *w = None;
                }
                (close::UNKNOWN_PEER, e)
            };
            let client_msg = frame::recv_raw(ws, 1024).await.map_err(proto_err)?;
            let (state, my_msg) = pairing::pake_start(&code);
            frame::send_raw(ws, my_msg).await.map_err(proto_err)?;
            let k = state
                .finish(&client_msg)
                .map_err(|_| fail(RemoteError::PairingFailed))?;
            let psk = pairing::psk_from_pake(&k);
            let (secure, key) =
                frame::handshake(ws, me, false, HandshakeKind::Pair { psk: &psk }, |key| {
                    if claimed.matches(key) {
                        Ok(())
                    } else {
                        Err(RemoteError::IdentityMismatch)
                    }
                })
                .await
                .map_err(|e| {
                    fail(if matches!(e, RemoteError::Noise(_)) {
                        RemoteError::PairingFailed
                    } else {
                        e
                    })
                })?;
            let record = PeerRecord {
                id: claimed,
                name: hello.name,
                public_key: key,
                grant: Grant::Control,
                last_addr: None,
            };
            inner.peers.upsert(record.clone());
            *inner.pairing.lock().unwrap() = None;
            tracing::info!(peer = %record.id, name = %record.name, "paired");
            Ok((secure, record))
        }
        None => {
            let peers = inner.peers.clone();
            let mut found = None;
            let (secure, _) = frame::handshake(ws, me, false, HandshakeKind::Session, |key| {
                if !claimed.matches(key) {
                    return Err(RemoteError::IdentityMismatch);
                }
                found = peers.lookup_key(key);
                if found.is_some() {
                    Ok(())
                } else {
                    Err(RemoteError::UnknownPeer(claimed.to_string()))
                }
            })
            .await
            .map_err(|e| (close::UNKNOWN_PEER, e))?;
            Ok((secure, found.expect("verified above")))
        }
    }
}

struct SessionCtx<'a, B> {
    inner: &'a Inner<B>,
    id: u64,
    peer: PeerRecord,
    remote: Option<SocketAddr>,
    /// `state.subscribe` is active (state and queue events are forwarded).
    subscribed: bool,
    min_state_version: u64,
    min_queue_version: u64,
    outbox: Vec<Envelope>,
}

async fn run_session<B: PlayerBackend, S: Io>(
    inner: Arc<Inner<B>>,
    mut ws: WebSocketStream<S>,
    mut secure: Secure,
    peer: PeerRecord,
    remote: Option<SocketAddr>,
) -> Result<()> {
    let id = inner.next_session.fetch_add(1, Ordering::SeqCst);
    let (kill_tx, mut kill_rx) = watch::channel(None);
    let summary = SessionSummary {
        peer: peer.id.clone(),
        name: peer.name.clone(),
        grant: peer.grant,
    };
    inner.sessions.lock().unwrap().insert(
        id,
        SessionSlot {
            summary,
            kill: kill_tx,
        },
    );
    let caller = Caller {
        peer: peer.clone(),
        session: id,
        remote,
    };
    inner.backend.session_opened(&caller);
    let result = session_loop(&inner, &mut ws, &mut secure, peer, id, remote, &mut kill_rx).await;
    inner.sessions.lock().unwrap().remove(&id);
    inner.backend.session_closed(&caller);
    // A session that dies mid-transfer must not leave the source frozen.
    {
        let mut t = inner.transfer.lock().unwrap();
        if t.as_ref()
            .is_some_and(|t| t.session == id && t.role == TransferRole::Source)
        {
            *t = None;
        }
    }
    match &result {
        Err(RemoteError::Closed(_)) => {}
        Err(RemoteError::Noise(_)) => frame::close(&mut ws, close::DECRYPT_FAILED, "decrypt").await,
        Err(RemoteError::Timeout) => frame::close(&mut ws, close::TIMEOUT, "keepalive").await,
        Err(_) => frame::close(&mut ws, close::PROTOCOL_ERROR, "protocol").await,
        Ok(code) => frame::close(&mut ws, *code, "").await,
    }
    result.map(|_| ())
}

async fn send<S: Io>(
    ws: &mut WebSocketStream<S>,
    secure: &mut Secure,
    env: &Envelope,
) -> Result<()> {
    let ct = secure.seal(env)?;
    frame::send_raw(ws, ct).await
}

/// Returns the close code to use on a clean exit.
async fn session_loop<B: PlayerBackend, S: Io>(
    inner: &Inner<B>,
    ws: &mut WebSocketStream<S>,
    secure: &mut Secure,
    peer: PeerRecord,
    id: u64,
    remote: Option<SocketAddr>,
    kill_rx: &mut watch::Receiver<Option<u16>>,
) -> Result<u16> {
    let welcome = welcome_body(inner, peer.grant);
    send(ws, secure, &Envelope::event("session.welcome", welcome)).await?;
    let mut ctx = SessionCtx {
        inner,
        id,
        peer,
        remote,
        subscribed: false,
        min_state_version: 0,
        min_queue_version: 0,
        outbox: Vec::new(),
    };
    // One receiver for the whole session: custom events reach every session;
    // state and queue events only subscribed ones.
    let mut events = Some(inner.backend.subscribe());
    let mut deadline = Instant::now() + inner.cfg.keepalive_timeout;
    loop {
        for env in std::mem::take(&mut ctx.outbox) {
            send(ws, secure, &env).await?;
        }
        let event = async {
            match events.as_mut() {
                Some(rx) => Some(rx.recv().await),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            raw = frame::recv_raw(ws, MAX_NOISE_FRAME) => {
                let raw = raw?;
                deadline = Instant::now() + inner.cfg.keepalive_timeout;
                let env = match secure.open(&raw) {
                    Ok(e) => e,
                    Err(RemoteError::Json(e)) => return Err(RemoteError::Protocol(format!("bad envelope: {e}"))),
                    Err(e) => return Err(e),
                };
                if let Some(resp) = handle_envelope(&mut ctx, env).await? {
                    send(ws, secure, &resp).await?;
                }
            }
            ev = event => match ev {
                Some(Ok(BackendEvent::Revoked(d))) if d == ctx.peer.id => return Ok(close::UNKNOWN_PEER),
                Some(Ok(ev)) => {
                    if let Some(env) = ctx.filter_event(ev) {
                        send(ws, secure, &env).await?;
                    }
                }
                Some(Err(broadcast::error::RecvError::Lagged(_))) => {
                    if ctx.subscribed {
                        ctx.resync();
                    }
                }
                Some(Err(broadcast::error::RecvError::Closed)) | None => events = None,
            },
            _ = kill_rx.changed() => {
                return Ok(kill_rx.borrow().unwrap_or(close::NORMAL));
            }
            _ = tokio::time::sleep_until(deadline.into()) => return Err(RemoteError::Timeout),
        }
    }
}

fn welcome_body<B: PlayerBackend>(inner: &Inner<B>, grant: Grant) -> Value {
    let mut caps = inner.backend.capabilities();
    if !caps.iter().any(|c| c == "transfer") {
        caps.push("transfer".into());
    }
    json!({
        "device": device_info(inner),
        "grant": grant,
        "capabilities": caps,
        "server_time_ms": now_ms(),
    })
}

fn device_info<B: PlayerBackend>(inner: &Inner<B>) -> DeviceInfo {
    DeviceInfo {
        id: inner.cfg.identity.device_id(),
        name: inner.cfg.name.clone(),
        kind: inner.cfg.kind,
        roles: inner.cfg.roles.clone(),
    }
}

impl<B: PlayerBackend> SessionCtx<'_, B> {
    fn filter_event(&mut self, ev: BackendEvent) -> Option<Envelope> {
        match ev {
            BackendEvent::Custom { target, t, body } => {
                let mine = match target {
                    EventTarget::All => true,
                    EventTarget::Device(d) => d == self.peer.id,
                    EventTarget::Session(s) => s == self.id,
                };
                mine.then(|| Envelope::event(&t, body))
            }
            _ if !self.subscribed => None,
            BackendEvent::State(s) if s.version > self.min_state_version => Some(Envelope::event(
                "state.changed",
                serde_json::to_value(s).ok()?,
            )),
            BackendEvent::Queue(q) if q.version > self.min_queue_version => {
                let mut v = serde_json::to_value(&q).ok()?;
                // An edit too large for one frame degrades to a reset (PROTOCOL.md §8.3).
                if serde_json::to_vec(&v).map_or(true, |b| b.len() > PAGE_BUDGET) {
                    v = json!({"version": q.version, "base": q.base, "ops": [QueueOp::Reset]});
                }
                Some(Envelope::event("queue.changed", v))
            }
            _ => None,
        }
    }

    /// After a lagged broadcast: send a full state (base 0) and a queue reset.
    fn resync(&mut self) {
        let state = self.inner.backend.state();
        let set = match serde_json::to_value(&state) {
            Ok(Value::Object(m)) => m,
            _ => return,
        };
        self.min_state_version = state.version;
        self.min_queue_version = state.queue.version;
        self.outbox.push(Envelope::event(
            "state.changed",
            json!({"version": state.version, "base": 0, "set": set}),
        ));
        self.outbox.push(Envelope::event(
            "queue.changed",
            json!({"version": state.queue.version, "base": 0, "ops": [QueueOp::Reset]}),
        ));
    }

    fn require_control(&self) -> std::result::Result<(), ErrorBody> {
        match self.peer.grant {
            Grant::Control => Ok(()),
            Grant::Observe => Err(ErrorBody::new(ErrorCode::Forbidden, "observe grant")),
        }
    }

    /// Clears an expired transfer and returns the active one, if any.
    fn active_transfer(&self) -> Option<ActiveTransfer> {
        let mut t = self.inner.transfer.lock().unwrap();
        if t.as_ref().is_some_and(|t| Instant::now() > t.deadline) {
            *t = None;
        }
        t.clone()
    }

    fn frozen_for_me(&self) -> bool {
        self.active_transfer()
            .is_some_and(|t| t.role == TransferRole::Source && t.session != self.id)
    }
}

async fn handle_envelope<B: PlayerBackend>(
    ctx: &mut SessionCtx<'_, B>,
    env: Envelope,
) -> Result<Option<Envelope>> {
    match env.k {
        Kind::Req => {}
        // Controllers do not answer requests from us (we send none); ignore stray responses and events.
        Kind::Res | Kind::Err | Kind::Evt => return Ok(None),
    }
    let (Some(id), Some(t)) = (env.id, env.t.clone()) else {
        return Err(RemoteError::Protocol("request without id or type".into()));
    };
    let result = match Request::parse(&t, env.body()) {
        Ok(req) => handle_request(ctx, req).await,
        Err(e) => Err(e),
    };
    Ok(Some(match result {
        Ok(v) => Envelope::response(id, v),
        Err(e) => Envelope::error(id, e),
    }))
}

async fn handle_request<B: PlayerBackend>(
    ctx: &mut SessionCtx<'_, B>,
    req: Request,
) -> std::result::Result<Value, ErrorBody> {
    let backend = ctx.inner.backend.clone();
    match req {
        Request::Extension { t, body } => {
            ctx.require_control()?;
            let caller = Caller {
                peer: ctx.peer.clone(),
                session: ctx.id,
                remote: ctx.remote,
            };
            backend.extension(&caller, &t, body).await
        }
        Request::Ping { t0 } => Ok(json!({"t0": t0, "t1": now_ms()})),
        Request::DeviceInfo => Ok(serde_json::to_value(device_info(ctx.inner)).unwrap_or_default()),
        Request::Subscribe { since } => {
            let state = backend.state();
            ctx.min_state_version = state.version;
            ctx.min_queue_version = state.queue.version;
            ctx.subscribed = true;
            if since.is_none() {
                let mut offset = 0;
                loop {
                    let page = backend.queue_page(offset, 1000, PAGE_BUDGET);
                    let n = page.items.len();
                    let total = page.total;
                    ctx.outbox.push(Envelope::event(
                        "queue.page",
                        serde_json::to_value(page).unwrap_or_default(),
                    ));
                    offset += n;
                    if n == 0 || offset >= total {
                        break;
                    }
                }
            }
            if since == Some(state.version) {
                Ok(json!({}))
            } else {
                Ok(json!({ "state": state }))
            }
        }
        Request::Unsubscribe => {
            ctx.subscribed = false;
            Ok(json!({}))
        }
        Request::QueueGet { offset, limit } => {
            Ok(
                serde_json::to_value(backend.queue_page(offset, limit, PAGE_BUDGET))
                    .unwrap_or_default(),
            )
        }
        Request::ArtGet { key, max_px } => backend.art(&key, max_px).await,
        Request::Player(cmd) => {
            ctx.require_control()?;
            if cmd.edits_queue() && ctx.frozen_for_me() {
                return Err(ErrorBody::new(ErrorCode::Busy, "transfer in progress"));
            }
            backend.execute(cmd).await
        }
        Request::ReplaceForTransfer { transfer_id, cmd } => {
            ctx.require_control()?;
            if ctx.frozen_for_me() {
                return Err(ErrorBody::new(ErrorCode::Busy, "transfer in progress"));
            }
            let r = backend.execute(cmd).await?;
            *ctx.inner.transfer.lock().unwrap() = Some(ActiveTransfer {
                id: transfer_id,
                role: TransferRole::Target,
                session: ctx.id,
                deadline: Instant::now() + TRANSFER_FREEZE,
                replaced: true,
            });
            Ok(r)
        }
        Request::TransferPrepare { transfer_id } => {
            ctx.require_control()?;
            if let Some(t) = ctx.active_transfer()
                && t.id != transfer_id
            {
                return Err(ErrorBody::new(
                    ErrorCode::Busy,
                    "another transfer is active",
                ));
            }
            *ctx.inner.transfer.lock().unwrap() = Some(ActiveTransfer {
                id: transfer_id,
                role: TransferRole::Source,
                session: ctx.id,
                deadline: Instant::now() + TRANSFER_FREEZE,
                replaced: false,
            });
            let state = backend.state();
            let total = state.queue.length;
            Ok(json!({"state": state, "queue_total": total}))
        }
        Request::TransferCommitSource {
            transfer_id,
            action,
        } => {
            ctx.require_control()?;
            let active = ctx.active_transfer();
            match active {
                Some(t) if t.id == transfer_id && t.role == TransferRole::Source => {}
                _ => return Err(ErrorBody::new(ErrorCode::NotFound, "no such transfer")),
            }
            let cmd = match action {
                SourceAction::Pause => Some(PlayerCommand::Pause),
                SourceAction::Stop => Some(PlayerCommand::Stop),
                SourceAction::None => None,
            };
            *ctx.inner.transfer.lock().unwrap() = None;
            if let Some(cmd) = cmd {
                backend.execute(cmd).await?;
            }
            Ok(json!({}))
        }
        Request::TransferCommitTarget {
            transfer_id,
            start_index,
            position_ms,
            play,
            start_at_ms: _,
        } => {
            ctx.require_control()?;
            {
                let mut t = ctx.inner.transfer.lock().unwrap();
                if t.as_ref().is_some_and(|t| t.id == transfer_id) {
                    *t = None;
                }
            }
            backend
                .execute(PlayerCommand::Start {
                    index: start_index,
                    position_ms,
                })
                .await?;
            if !play {
                backend.execute(PlayerCommand::Pause).await?;
            }
            Ok(json!({"playing_at_ms": now_ms()}))
        }
        Request::TransferAbort {
            transfer_id,
            role,
            restore,
        } => {
            ctx.require_control()?;
            let active = ctx
                .active_transfer()
                .filter(|t| t.id == transfer_id && t.role == role);
            if let Some(t) = active {
                *ctx.inner.transfer.lock().unwrap() = None;
                if role == TransferRole::Target && restore && t.replaced {
                    backend
                        .execute(PlayerCommand::QueueClear { if_version: None })
                        .await?;
                }
            }
            Ok(json!({}))
        }
    }
}
