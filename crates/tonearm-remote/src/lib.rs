//! Remote-control protocol for tonearm instances, as specified in `PROTOCOL.md`
//! (version 1) at the repository root.
//!
//! The crate is transport-complete but playback-agnostic:
//!
//! * a **player** exposes its state through [`server::PlayerServer`], driven by
//!   an implementation of [`backend::PlayerBackend`];
//! * a **controller** opens [`client::Session`]s with [`client::Controller`],
//!   mirrors state with [`replica::StateReplica`] / [`replica::QueueReplica`]
//!   and moves playback between players with [`handoff::transfer`];
//! * devices find each other with [`discovery`] (mDNS, feature `discovery`) or
//!   by manual address entry, and trust each other after [pairing](pairing).
//!
//! [`fake::FakePlayer`] is a complete in-memory backend used by tests and by
//! the `remote-demo` example.

pub mod backend;
pub mod client;
#[cfg(feature = "discovery")]
pub mod discovery;
pub mod error;
pub mod fake;
mod frame;
pub mod handoff;
pub mod hub;
pub mod id;
pub mod model;
pub mod pairing;
pub mod relay;
pub mod replica;
pub mod request;
pub mod server;
pub mod store;
pub mod trust;
pub mod wire;

pub use error::RemoteError;
pub use id::{DeviceId, Identity};

/// Protocol major version implemented by this crate.
pub const PROTOCOL_VERSION: u32 = 1;
/// All protocol majors this crate can speak.
pub const SUPPORTED_VERSIONS: &[u32] = &[PROTOCOL_VERSION];
/// Default TCP port (PROTOCOL.md §3.1).
pub const DEFAULT_PORT: u16 = 47130;
/// WebSocket path (PROTOCOL.md §4).
pub const WS_PATH: &str = "/tonearm/v1";
/// DNS-SD service type (PROTOCOL.md §3.1).
pub const SERVICE_TYPE: &str = "_tonearm._tcp.local.";
/// Protocol identifier carried in `hello`.
pub const PROTO_NAME: &str = "tonearm-remote";

/// Milliseconds since the Unix epoch according to the local wall clock.
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
