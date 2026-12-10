//! Relay bridging for hubs (PROTOCOL.md §16.5): pairs two WebSocket
//! connections by relay id and single-use tokens, then forwards every message
//! unchanged in both directions. The bridged peers run an end-to-end Noise
//! session; the hub only ever sees ciphertext.

use crate::id::DeviceId;
use crate::wire::{ErrorBody, ErrorCode};
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// URL path prefix of relay endpoints.
pub const RELAY_PATH: &str = "/tonearm/v1/relay/";
/// A relay must be joined by both ends within this time.
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PENDING_PER_TARGET: usize = 8;
const MAX_PENDING_PER_CONTROLLER: usize = 4;

/// What the hub hands out for one relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayTicket {
    pub relay: String,
    pub controller_token: String,
    pub target_token: String,
}

impl RelayTicket {
    /// The endpoint path one side connects to.
    pub fn path(relay: &str, token: &str) -> String {
        format!("{RELAY_PATH}{relay}?t={token}")
    }
}

struct Slot {
    tokens: [String; 2],
    used: [bool; 2],
    from: DeviceId,
    to: DeviceId,
    created: Instant,
    waiting: Option<WebSocketStream<TcpStream>>,
}

/// Pending relays of a hub. Shared between the hub backend (which creates
/// relays) and the server (which accepts the two connections).
#[derive(Default)]
pub struct RelayTable {
    slots: Mutex<HashMap<String, Slot>>,
}

impl std::fmt::Debug for RelayTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.slots.lock().map(|s| s.len()).unwrap_or(0);
        f.debug_struct("RelayTable").field("pending", &n).finish()
    }
}

fn random_token(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    data_encoding::BASE32_NOPAD.encode(&b).to_lowercase()
}

impl RelayTable {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    fn purge(slots: &mut HashMap<String, Slot>) {
        slots.retain(|_, s| s.created.elapsed() < JOIN_TIMEOUT);
    }

    /// Creates a relay from controller `from` to target `to`.
    pub fn create(&self, from: &DeviceId, to: &DeviceId) -> Result<RelayTicket, ErrorBody> {
        let mut slots = self.slots.lock().unwrap();
        Self::purge(&mut slots);
        if slots.values().filter(|s| &s.to == to).count() >= MAX_PENDING_PER_TARGET
            || slots.values().filter(|s| &s.from == from).count() >= MAX_PENDING_PER_CONTROLLER
        {
            return Err(ErrorBody::new(ErrorCode::Busy, "too many pending relays"));
        }
        let ticket = RelayTicket {
            relay: random_token(10),
            controller_token: random_token(16),
            target_token: random_token(16),
        };
        slots.insert(
            ticket.relay.clone(),
            Slot {
                tokens: [ticket.controller_token.clone(), ticket.target_token.clone()],
                used: [false, false],
                from: from.clone(),
                to: to.clone(),
                created: Instant::now(),
                waiting: None,
            },
        );
        Ok(ticket)
    }

    /// Parses `path?query` of an incoming request; returns `(relay, side)` when
    /// it names a live relay and an unused token.
    pub(crate) fn check(&self, path: &str, query: Option<&str>) -> Option<(String, usize)> {
        let relay = path.strip_prefix(RELAY_PATH)?;
        let token = query?.split('&').find_map(|kv| kv.strip_prefix("t="))?;
        let mut slots = self.slots.lock().unwrap();
        Self::purge(&mut slots);
        let slot = slots.get(relay)?;
        let side = slot.tokens.iter().position(|t| t == token)?;
        (!slot.used[side]).then(|| (relay.to_owned(), side))
    }

    /// Adds one side; splices once both are present.
    pub(crate) async fn join(&self, relay: &str, side: usize, ws: WebSocketStream<TcpStream>) {
        let other = {
            let mut slots = self.slots.lock().unwrap();
            let Some(slot) = slots.get_mut(relay) else {
                return;
            };
            if slot.used[side] {
                return;
            }
            slot.used[side] = true;
            match slot.waiting.take() {
                Some(other) => {
                    slots.remove(relay);
                    other
                }
                None => {
                    slot.waiting = Some(ws);
                    return;
                }
            }
        };
        tracing::debug!(relay, "relay joined");
        splice(ws, other).await;
    }
}

/// Forwards messages both ways until one side closes, then closes the other.
async fn splice(a: WebSocketStream<TcpStream>, b: WebSocketStream<TcpStream>) {
    let (mut a_tx, mut a_rx) = a.split();
    let (mut b_tx, mut b_rx) = b.split();
    loop {
        tokio::select! {
            m = a_rx.next() => match m {
                Some(Ok(m @ (Message::Binary(_) | Message::Text(_)))) => {
                    if b_tx.send(m).await.is_err() { break; }
                }
                Some(Ok(Message::Close(f))) => { let _ = b_tx.send(Message::Close(f)).await; break; }
                Some(Ok(_)) => {}
                _ => { let _ = b_tx.close().await; break; }
            },
            m = b_rx.next() => match m {
                Some(Ok(m @ (Message::Binary(_) | Message::Text(_)))) => {
                    if a_tx.send(m).await.is_err() { break; }
                }
                Some(Ok(Message::Close(f))) => { let _ = a_tx.send(Message::Close(f)).await; break; }
                Some(Ok(_)) => {}
                _ => { let _ = a_tx.close().await; break; }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;

    #[test]
    fn tokens_name_one_side_and_limits_apply() {
        let t = RelayTable::new();
        let (a, b) = (
            Identity::generate().device_id(),
            Identity::generate().device_id(),
        );
        let ticket = t.create(&a, &b).unwrap();
        let path = format!("{RELAY_PATH}{}", ticket.relay);
        let q = |tok: &str| format!("t={tok}");
        assert_eq!(
            t.check(&path, Some(&q(&ticket.controller_token)))
                .map(|x| x.1),
            Some(0)
        );
        assert_eq!(
            t.check(&path, Some(&q(&ticket.target_token))).map(|x| x.1),
            Some(1)
        );
        assert!(t.check(&path, Some("t=forged")).is_none());
        assert!(t.check(&path, None).is_none());
        assert!(
            t.check("/tonearm/v1/relay/other", Some(&q(&ticket.target_token)))
                .is_none()
        );
        assert!(
            t.check("/elsewhere", Some(&q(&ticket.target_token)))
                .is_none()
        );
        // A controller may hold only a few pending relays.
        for _ in 1..MAX_PENDING_PER_CONTROLLER {
            t.create(&a, &b).unwrap();
        }
        assert_eq!(t.create(&a, &b).unwrap_err().code, ErrorCode::Busy);
    }
}
