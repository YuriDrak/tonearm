//! Controller side: connecting, pairing and talking to players.

use crate::error::{RemoteError, Result};
use crate::frame::{self, HandshakeKind, Secure};
use crate::id::{DeviceId, Identity};
use crate::model::DeviceInfo;
use crate::pairing;
use crate::request::PlayerCommand;
use crate::trust::{Grant, PeerRecord, PeerStore};
use crate::wire::{
    Envelope, ErrorBody, Hello, HelloMode, HelloReply, Kind, MAX_HELLO_FRAME, MAX_NOISE_FRAME,
    close,
};
use crate::{PROTO_NAME, SUPPORTED_VERSIONS, WS_PATH, now_ms};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Timing parameters for sessions.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub ping_interval: Duration,
    pub idle_timeout: Duration,
    pub request_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            ping_interval: Duration::from_secs(15),
            idle_timeout: Duration::from_secs(45),
            request_timeout: Duration::from_secs(10),
        }
    }
}

/// `session.welcome` body.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Welcome {
    pub device: DeviceInfo,
    pub grant: Grant,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub server_time_ms: i64,
}

impl Welcome {
    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }
}

/// An event received from a player.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub t: String,
    pub b: Value,
}

/// Creates sessions to players.
pub struct Controller {
    identity: Identity,
    name: String,
    peers: Arc<dyn PeerStore>,
    pub timing: Timing,
}

impl std::fmt::Debug for Controller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Controller")
            .field("id", &self.identity.device_id())
            .field("name", &self.name)
            .finish()
    }
}

impl Controller {
    pub fn new(identity: Identity, name: impl Into<String>, peers: Arc<dyn PeerStore>) -> Self {
        Controller {
            identity,
            name: name.into(),
            peers,
            timing: Timing::default(),
        }
    }

    pub fn device_id(&self) -> DeviceId {
        self.identity.device_id()
    }

    /// Opens a session to an already paired player at `addr` (`host:port`).
    pub async fn connect(&self, addr: &str) -> Result<Session> {
        self.open(&format!("ws://{addr}{WS_PATH}"), Some(addr), None)
            .await
    }

    /// Pairs with a player using the code it displays, then returns the session.
    pub async fn pair(&self, addr: &str, code: &str) -> Result<Session> {
        let code = pairing::normalise_code(code).ok_or(RemoteError::PairingFailed)?;
        self.open(&format!("ws://{addr}{WS_PATH}"), Some(addr), Some(code))
            .await
    }

    /// Opens a session to a paired player through any WebSocket URL, such as a
    /// hub relay (PROTOCOL.md §16.5). The stored address of the peer is kept.
    pub async fn connect_url(&self, url: &str) -> Result<Session> {
        self.open(url, None, None).await
    }

    async fn open(&self, url: &str, addr: Option<&str>, code: Option<String>) -> Result<Session> {
        let (ws, _) =
            tokio_tungstenite::connect_async_with_config(url, Some(frame::ws_config()), true)
                .await?;
        let pairing = code.is_some();
        let mut ws = ws;
        let res = tokio::time::timeout(HANDSHAKE_TIMEOUT, self.prelude(&mut ws, code)).await;
        let (mut secure, server_id, key) = match res {
            Err(_) => {
                frame::close(&mut ws, close::TIMEOUT, "handshake timeout").await;
                return Err(RemoteError::Timeout);
            }
            Ok(Err(e)) => {
                let code = match e {
                    RemoteError::UnknownPeer(_) | RemoteError::IdentityMismatch => {
                        close::UNKNOWN_PEER
                    }
                    _ => close::PROTOCOL_ERROR,
                };
                frame::close(&mut ws, code, "").await;
                return Err(e);
            }
            Ok(Ok(v)) => v,
        };
        // The first transport frame must be the welcome. In pairing mode, a wrong
        // code shows up here as the server closing the connection.
        let welcome_frame = match frame::recv_raw(&mut ws, MAX_NOISE_FRAME).await {
            Ok(f) => f,
            Err(RemoteError::Closed(_)) if pairing => return Err(RemoteError::PairingFailed),
            Err(e) => return Err(e),
        };
        let env = secure.open(&welcome_frame)?;
        if env.k != Kind::Evt || env.t.as_deref() != Some("session.welcome") {
            frame::close(&mut ws, close::PROTOCOL_ERROR, "expected welcome").await;
            return Err(RemoteError::Protocol("expected session.welcome".into()));
        }
        let welcome: Welcome = serde_json::from_value(env.body())?;
        if welcome.device.id != server_id {
            frame::close(&mut ws, close::UNKNOWN_PEER, "").await;
            return Err(RemoteError::IdentityMismatch);
        }
        let existing = self.peers.get(&server_id);
        self.peers.upsert(PeerRecord {
            id: server_id.clone(),
            name: welcome.device.name.clone(),
            public_key: key,
            last_addr: addr
                .map(str::to_owned)
                .or_else(|| existing.as_ref().and_then(|p| p.last_addr.clone())),
            grant: existing.map_or(Grant::Control, |p| p.grant),
        });
        Ok(Session::spawn(ws, secure, welcome, self.timing))
    }

    async fn prelude(
        &self,
        ws: &mut Ws,
        code: Option<String>,
    ) -> Result<(Secure, DeviceId, [u8; 32])> {
        let hello = Hello {
            proto: PROTO_NAME.into(),
            versions: SUPPORTED_VERSIONS.to_vec(),
            mode: if code.is_some() {
                HelloMode::Pair
            } else {
                HelloMode::Session
            },
            id: self.identity.device_id(),
            name: self.name.clone(),
            pake: code.as_ref().map(|_| "spake2".to_owned()),
        };
        frame::send_raw(ws, serde_json::to_vec(&hello)?).await?;
        let reply: HelloReply =
            serde_json::from_slice(&frame::recv_raw(ws, MAX_HELLO_FRAME).await?)?;
        if let Some(err) = reply.error {
            return Err(match err.as_str() {
                "version_mismatch" => {
                    RemoteError::VersionMismatch(reply.versions.unwrap_or_default())
                }
                "pairing_closed" => RemoteError::PairingFailed,
                _ => RemoteError::Rejected(err),
            });
        }
        let server_id = reply
            .id
            .ok_or_else(|| RemoteError::Protocol("hello reply without id".into()))?;
        match code {
            Some(code) => {
                let (state, msg) = pairing::pake_start(&code);
                frame::send_raw(ws, msg).await?;
                let theirs = frame::recv_raw(ws, 1024).await?;
                let k = state
                    .finish(&theirs)
                    .map_err(|_| RemoteError::PairingFailed)?;
                let psk = pairing::psk_from_pake(&k);
                let sid = server_id.clone();
                let (secure, key) = frame::handshake(
                    ws,
                    &self.identity,
                    true,
                    HandshakeKind::Pair { psk: &psk },
                    |key| {
                        if sid.matches(key) {
                            Ok(())
                        } else {
                            Err(RemoteError::IdentityMismatch)
                        }
                    },
                )
                .await?;
                Ok((secure, server_id, key))
            }
            None => {
                let peers = self.peers.clone();
                let sid = server_id.clone();
                let (secure, key) =
                    frame::handshake(ws, &self.identity, true, HandshakeKind::Session, |key| {
                        if !sid.matches(key) {
                            return Err(RemoteError::IdentityMismatch);
                        }
                        match peers.lookup_key(key) {
                            Some(_) => Ok(()),
                            None => Err(RemoteError::UnknownPeer(sid.to_string())),
                        }
                    })
                    .await?;
                Ok((secure, server_id, key))
            }
        }
    }
}

/// Clock-offset estimator (PROTOCOL.md §7.4): keeps the sample with the lowest RTT.
#[derive(Debug, Clone, Default)]
pub struct ClockEstimator {
    samples: Vec<(i64, i64)>, // (rtt, offset)
}

impl ClockEstimator {
    pub fn add(&mut self, t0: i64, t1: i64, received_at: i64) {
        let rtt = (received_at - t0).max(0);
        let offset = t1 - (t0 + rtt / 2);
        self.samples.push((rtt, offset));
        if self.samples.len() > 8 {
            self.samples.remove(0);
        }
    }
    /// Player clock minus local clock, in ms.
    pub fn offset(&self) -> Option<i64> {
        self.samples
            .iter()
            .min_by_key(|(rtt, _)| *rtt)
            .map(|(_, o)| *o)
    }
}

enum Outgoing {
    Request {
        env: Envelope,
        reply: oneshot::Sender<Result<Value>>,
    },
    Close,
}

/// An open session to one player.
pub struct Session {
    welcome: Welcome,
    tx: mpsc::Sender<Outgoing>,
    events: mpsc::UnboundedReceiver<Event>,
    next_id: Arc<AtomicU64>,
    clock: Arc<Mutex<ClockEstimator>>,
    initial_offset: i64,
    timing: Timing,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("peer", &self.welcome.device.id)
            .finish_non_exhaustive()
    }
}

impl Session {
    fn spawn(ws: Ws, secure: Secure, welcome: Welcome, timing: Timing) -> Session {
        let (tx, rx) = mpsc::channel(64);
        let (ev_tx, events) = mpsc::unbounded_channel();
        let next_id = Arc::new(AtomicU64::new(1));
        let clock = Arc::new(Mutex::new(ClockEstimator::default()));
        let initial_offset = welcome.server_time_ms - now_ms();
        tokio::spawn(connection_task(
            ws,
            secure,
            rx,
            ev_tx,
            next_id.clone(),
            clock.clone(),
            timing,
        ));
        Session {
            welcome,
            tx,
            events,
            next_id,
            clock,
            initial_offset,
            timing,
        }
    }

    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    pub fn peer_id(&self) -> &DeviceId {
        &self.welcome.device.id
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Sends a request and waits for its response body.
    pub async fn request(&self, t: &str, body: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Outgoing::Request {
                env: Envelope::request(id, t, body),
                reply,
            })
            .await
            .map_err(|_| RemoteError::Closed(None))?;
        match tokio::time::timeout(self.timing.request_timeout, rx).await {
            Err(_) => Err(RemoteError::Timeout),
            Ok(Err(_)) => Err(RemoteError::Closed(None)),
            Ok(Ok(r)) => r,
        }
    }

    pub async fn command(&self, cmd: &PlayerCommand) -> Result<Value> {
        let (t, b) = cmd.to_wire();
        self.request(t, b).await
    }

    /// Next event, or `None` once the session is closed.
    pub async fn next_event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    /// Takes the event stream, so one task can consume events while the session
    /// is shared (e.g. in an `Arc`) for requests. Later `next_event` calls return `None`.
    pub fn take_events(&mut self) -> mpsc::UnboundedReceiver<Event> {
        std::mem::replace(&mut self.events, mpsc::unbounded_channel().1)
    }

    pub fn try_next_event(&mut self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Measures RTT and refines the clock offset.
    pub async fn ping(&self) -> Result<Duration> {
        let t0 = now_ms();
        let start = Instant::now();
        let r = self.request("sys.ping", json!({ "t0": t0 })).await?;
        let rtt = start.elapsed();
        if let Some(t1) = r.get("t1").and_then(Value::as_i64) {
            self.clock.lock().unwrap().add(t0, t1, now_ms());
        }
        Ok(rtt)
    }

    /// Player clock minus local clock, in ms.
    pub fn clock_offset_ms(&self) -> i64 {
        self.clock
            .lock()
            .unwrap()
            .offset()
            .unwrap_or(self.initial_offset)
    }

    /// The current time on the player's clock.
    pub fn player_now_ms(&self) -> i64 {
        now_ms() + self.clock_offset_ms()
    }

    pub async fn close(self) {
        let _ = self.tx.send(Outgoing::Close).await;
    }
}

async fn connection_task(
    mut ws: Ws,
    mut secure: Secure,
    mut rx: mpsc::Receiver<Outgoing>,
    events: mpsc::UnboundedSender<Event>,
    next_id: Arc<AtomicU64>,
    clock: Arc<Mutex<ClockEstimator>>,
    timing: Timing,
) {
    let mut pending: HashMap<u64, oneshot::Sender<Result<Value>>> = HashMap::new();
    let mut pings: HashMap<u64, i64> = HashMap::new();
    let mut ping_timer = tokio::time::interval(timing.ping_interval);
    ping_timer.tick().await; // first tick is immediate
    let mut deadline = Instant::now() + timing.idle_timeout;
    let exit: RemoteError = loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(Outgoing::Request { env, reply }) => {
                    let id = env.id.unwrap_or_default();
                    match secure.seal(&env) {
                        Ok(ct) => {
                            if let Err(e) = frame::send_raw(&mut ws, ct).await {
                                let _ = reply.send(Err(RemoteError::Closed(None)));
                                break e;
                            }
                            pending.insert(id, reply);
                        }
                        Err(e) => { let _ = reply.send(Err(e)); }
                    }
                }
                Some(Outgoing::Close) | None => {
                    frame::close(&mut ws, close::NORMAL, "").await;
                    break RemoteError::Closed(Some(close::NORMAL));
                }
            },
            raw = frame::recv_raw(&mut ws, MAX_NOISE_FRAME) => {
                let raw = match raw { Ok(r) => r, Err(e) => break e };
                deadline = Instant::now() + timing.idle_timeout;
                let env = match secure.open(&raw) {
                    Ok(env) => env,
                    Err(e @ RemoteError::Noise(_)) => {
                        frame::close(&mut ws, close::DECRYPT_FAILED, "").await;
                        break e;
                    }
                    Err(e) => {
                        frame::close(&mut ws, close::PROTOCOL_ERROR, "").await;
                        break e;
                    }
                };
                match env.k {
                    Kind::Res | Kind::Err => {
                        let Some(id) = env.id else { continue };
                        let body = env.body();
                        if let Some(t0) = pings.remove(&id) {
                            if let Some(t1) = body.get("t1").and_then(Value::as_i64) {
                                clock.lock().unwrap().add(t0, t1, now_ms());
                            }
                            continue;
                        }
                        if let Some(reply) = pending.remove(&id) {
                            let r = if env.k == Kind::Res {
                                Ok(body)
                            } else {
                                Err(serde_json::from_value::<ErrorBody>(body)
                                    .map(RemoteError::Response)
                                    .unwrap_or_else(RemoteError::Json))
                            };
                            let _ = reply.send(r);
                        }
                    }
                    Kind::Evt => {
                        if let Some(t) = env.t.clone() {
                            let _ = events.send(Event { t, b: env.body() });
                        }
                    }
                    Kind::Req => {
                        if let Some(id) = env.id {
                            let t = env.t.unwrap_or_default();
                            let resp = Envelope::error(id, ErrorBody::unsupported(&t));
                            if let Ok(ct) = secure.seal(&resp) {
                                let _ = frame::send_raw(&mut ws, ct).await;
                            }
                        }
                    }
                }
            }
            _ = ping_timer.tick() => {
                let id = next_id.fetch_add(1, Ordering::SeqCst);
                let t0 = now_ms();
                if let Ok(ct) = secure.seal(&Envelope::request(id, "sys.ping", json!({"t0": t0}))) {
                    if let Err(e) = frame::send_raw(&mut ws, ct).await { break e; }
                    pings.insert(id, t0);
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                frame::close(&mut ws, close::TIMEOUT, "idle").await;
                break RemoteError::Timeout;
            }
        }
    };
    tracing::debug!(error = %exit, "controller session ended");
    let code = match exit {
        RemoteError::Closed(c) => c,
        _ => None,
    };
    for (_, reply) in pending {
        let _ = reply.send(Err(RemoteError::Closed(code)));
    }
}

/// Exponential reconnect backoff with ±20 % jitter (PROTOCOL.md §12).
#[derive(Debug, Clone)]
pub struct Backoff {
    attempt: u32,
    pub base: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff {
            attempt: 0,
            base: Duration::from_secs(1),
            max: Duration::from_secs(30),
        }
    }
}

impl Backoff {
    pub fn next_delay(&mut self) -> Duration {
        use rand::Rng;
        let exp = self
            .base
            .saturating_mul(1u32 << self.attempt.min(16))
            .min(self.max);
        self.attempt += 1;
        let jitter = rand::thread_rng().gen_range(0.8..=1.2);
        exp.mul_f64(jitter)
    }
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_estimator_prefers_lowest_rtt() {
        let mut c = ClockEstimator::default();
        c.add(1000, 6000, 1400); // rtt 400 → offset 4800
        c.add(2000, 7010, 2020); // rtt 20 → offset 5000
        assert_eq!(c.offset(), Some(5000));
    }

    #[test]
    fn backoff_grows_and_caps() {
        let mut b = Backoff::default();
        let d: Vec<_> = (0..8).map(|_| b.next_delay()).collect();
        assert!(d[0] >= Duration::from_millis(800) && d[0] <= Duration::from_millis(1200));
        assert!(d[3] >= Duration::from_millis(6400));
        assert!(d[7] <= Duration::from_secs(36));
        b.reset();
        assert!(b.next_delay() <= Duration::from_millis(1200));
    }
}
