//! The interface between the protocol server and the app's playback engine.

use crate::model::{PlayerState, QueueChanged, QueuePage, StateChanged};
use crate::request::PlayerCommand;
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

    /// `art.get`. The default implementation is unsupported.
    fn art(
        &self,
        _key: &str,
        _max_px: u32,
    ) -> impl Future<Output = Result<Value, ErrorBody>> + Send {
        async { Err(ErrorBody::unsupported("art.get")) }
    }
}
