//! Plaintext wire structures: hello (§4.1), envelope (§7), errors (§7.1),
//! close codes (§7.2).

use crate::id::DeviceId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Maximum size of a Phase A (hello) frame.
pub const MAX_HELLO_FRAME: usize = 4096;
/// Maximum Noise message size (ciphertext).
pub const MAX_NOISE_FRAME: usize = 65_535;
/// Maximum transport plaintext (Noise adds a 16-byte tag).
pub const MAX_PLAINTEXT: usize = MAX_NOISE_FRAME - 16;
/// Size budget used when packing variable-length pages, leaving room for the envelope.
pub const PAGE_BUDGET: usize = 60_000;

/// WebSocket close codes (PROTOCOL.md §7.2).
pub mod close {
    pub const NORMAL: u16 = 1000;
    pub const PROTOCOL_ERROR: u16 = 4000;
    pub const VERSION_MISMATCH: u16 = 4001;
    pub const DECRYPT_FAILED: u16 = 4002;
    pub const UNKNOWN_PEER: u16 = 4003;
    pub const PAIRING_CLOSED: u16 = 4004;
    pub const TIMEOUT: u16 = 4008;
    pub const SHUTDOWN: u16 = 4009;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelloMode {
    Session,
    Pair,
}

/// First frame, client → server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub proto: String,
    pub versions: Vec<u32>,
    pub mode: HelloMode,
    pub id: DeviceId,
    pub name: String,
    /// `"spake2"` (default) or `"none"` (QR pairing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pake: Option<String>,
}

/// Server answer to [`Hello`]: either a chosen `version` or an `error`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HelloReply {
    pub proto: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<DeviceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<u32>>,
}

/// Picks the highest major supported by both sides.
pub fn negotiate_version(ours: &[u32], theirs: &[u32]) -> Option<u32> {
    ours.iter().filter(|v| theirs.contains(v)).copied().max()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Req,
    Res,
    Err,
    Evt,
}

/// One transport-phase message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub k: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b: Option<Value>,
}

impl Envelope {
    pub fn request(id: u64, t: impl Into<String>, b: Value) -> Self {
        Envelope {
            k: Kind::Req,
            id: Some(id),
            t: Some(t.into()),
            b: non_empty(b),
        }
    }
    pub fn response(id: u64, b: Value) -> Self {
        Envelope {
            k: Kind::Res,
            id: Some(id),
            t: None,
            b: non_empty(b),
        }
    }
    pub fn error(id: u64, e: ErrorBody) -> Self {
        Envelope {
            k: Kind::Err,
            id: Some(id),
            t: None,
            b: Some(serde_json::to_value(e).expect("error body serialises")),
        }
    }
    pub fn event(t: impl Into<String>, b: Value) -> Self {
        Envelope {
            k: Kind::Evt,
            id: None,
            t: Some(t.into()),
            b: non_empty(b),
        }
    }
    /// Body, or an empty object.
    pub fn body(&self) -> Value {
        self.b
            .clone()
            .unwrap_or_else(|| Value::Object(Default::default()))
    }
}

fn non_empty(b: Value) -> Option<Value> {
    match &b {
        Value::Null => None,
        Value::Object(m) if m.is_empty() => None,
        _ => Some(b),
    }
}

/// Error codes (PROTOCOL.md §7.1). Unknown codes from newer peers map to `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    Unsupported,
    Forbidden,
    NotFound,
    Conflict,
    Unavailable,
    Busy,
    RateLimited,
    Timeout,
    Internal,
    #[serde(other)]
    Unknown,
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned));
        f.write_str(s.as_deref().unwrap_or("unknown"))
    }
}

/// Body of an `err` envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// Current version, sent with `conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ErrorBody {
            code,
            message: message.into(),
            retry_after_ms: None,
            version: None,
        }
    }
    pub fn bad_request(m: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, m)
    }
    pub fn unsupported(t: &str) -> Self {
        Self::new(
            ErrorCode::Unsupported,
            format!("unsupported request type {t}"),
        )
    }
    pub fn conflict(current: u64) -> Self {
        ErrorBody {
            version: Some(current),
            ..Self::new(ErrorCode::Conflict, format!("version is {current}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn version_negotiation_picks_highest_common() {
        assert_eq!(negotiate_version(&[1, 2, 3], &[2, 3, 4]), Some(3));
        assert_eq!(negotiate_version(&[1], &[2]), None);
    }

    #[test]
    fn envelope_omits_empty_fields() {
        let e = Envelope::request(7, "player.play", json!({}));
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({"k":"req","id":7,"t":"player.play"})
        );
    }

    #[test]
    fn unknown_error_codes_and_fields_are_tolerated() {
        let b: ErrorBody =
            serde_json::from_value(json!({"code":"quota_exceeded","message":"x","future":1}))
                .unwrap();
        assert_eq!(b.code, ErrorCode::Unknown);
        assert_eq!(ErrorCode::RateLimited.to_string(), "rate_limited");
    }
}
