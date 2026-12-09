//! Error type shared by client and server code.

use crate::wire::ErrorBody;

/// Any failure while speaking the protocol.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("websocket: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("noise: {0}")]
    Noise(#[from] snow::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The peer broke a framing or sequencing rule.
    #[error("protocol violation: {0}")]
    Protocol(String),
    /// No common protocol major. Carries the versions the peer supports.
    #[error("no common protocol version (peer supports {0:?})")]
    VersionMismatch(Vec<u32>),
    /// The peer refused the hello (`pairing_closed`, `busy`, …).
    #[error("rejected by peer: {0}")]
    Rejected(String),
    /// The peer's static key is not pinned.
    #[error("unknown or unpinned peer {0}")]
    UnknownPeer(String),
    /// The peer's static key does not hash to the device ID it announced.
    #[error("peer key does not match its announced device id")]
    IdentityMismatch,
    /// Wrong code, attempts exhausted or window closed.
    #[error("pairing failed")]
    PairingFailed,
    #[error("timed out")]
    Timeout,
    /// The connection is closed. Carries the WebSocket close code if known.
    #[error("connection closed (code {0:?})")]
    Closed(Option<u16>),
    /// The peer answered a request with an `err` envelope.
    #[error("{}: {}", .0.code, .0.message)]
    Response(ErrorBody),
}

impl RemoteError {
    /// The protocol error code, when the peer answered with an error.
    pub fn code(&self) -> Option<crate::wire::ErrorCode> {
        match self {
            RemoteError::Response(b) => Some(b.code),
            _ => None,
        }
    }
}

pub type Result<T, E = RemoteError> = std::result::Result<T, E>;
