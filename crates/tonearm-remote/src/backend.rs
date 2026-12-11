//! The interface between the protocol server and the app's playback engine.

use crate::id::DeviceId;
use crate::model::{PlayerState, QueueChanged, QueuePage, StateChanged};
use crate::request::PlayerCommand;
use crate::trust::PeerRecord;
use crate::wire::ErrorBody;
use serde_json::Value;
use std::future::Future;
use tokio::sync::broadcast;

/// Change notifications emitted by a backend. Versions must increase
/// monotonically and `base` must equal the previous version.
#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    State(StateChanged),
    Queue(QueueChanged),
    /// An event of the backend's own (e.g. `hub.devices_changed`), delivered to
    /// every authenticated session matching `target`, subscribed or not.
    Custom {
        target: EventTarget,
        t: String,
        body: Value,
    },
    /// The device's pin was removed: close its sessions (4003, PROTOCOL.md §6.3).
    Revoked(DeviceId),
}

/// Which sessions receive a [`BackendEvent::Custom`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTarget {
    All,
    Device(DeviceId),
    Session(u64),
}

/// The authenticated peer behind a request, and its session.
#[derive(Debug, Clone, PartialEq)]
pub struct Caller {
    pub peer: PeerRecord,
    pub session: u64,
    /// Address the peer's connection comes from, when it connected directly
    /// (none for sessions the player opened itself, such as relayed ones).
    pub remote: Option<std::net::SocketAddr>,
}

/// What a player must provide to be controllable remotely.
///
/// The server handles sessions, authentication, subscriptions, transfers and
/// freezes; the backend only owns the state and executes commands.
pub trait PlayerBackend: Send + Sync + 'static {
    /// Capability strings announced in `session.welcome` (besides `transfer`,
    /// which the server always provides).
    fn capabilities(&self) -> Vec<String>;

    /// Current authoritative state.
    fn state(&self) -> PlayerState;

    /// A page of the queue in play order, at most `byte_budget` bytes of JSON.
    fn queue_page(&self, offset: usize, limit: usize, byte_budget: usize) -> QueuePage;

    /// Subscribes to change events.
    fn subscribe(&self) -> broadcast::Receiver<BackendEvent>;

    /// Executes a command. The `Ok` value becomes the response body.
    fn execute(&self, cmd: PlayerCommand) -> impl Future<Output = Result<Value, ErrorBody>> + Send;

    /// A namespaced request (`hub.*`). The default implementation is unsupported.
    fn extension(
        &self,
        _caller: &Caller,
        t: &str,
        _body: Value,
    ) -> impl Future<Output = Result<Value, ErrorBody>> + Send {
        let t = t.to_owned();
        async move { Err(ErrorBody::unsupported(&t)) }
    }

    /// A session finished its handshake.
    fn session_opened(&self, _caller: &Caller) {}

    /// A session ended.
    fn session_closed(&self, _caller: &Caller) {}

    /// `art.get`. The default implementation is unsupported.
    fn art(
        &self,
        _key: &str,
        _max_px: u32,
    ) -> impl Future<Output = Result<Value, ErrorBody>> + Send {
        async { Err(ErrorBody::unsupported("art.get")) }
    }
}
