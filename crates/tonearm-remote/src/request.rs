//! Typed requests (PROTOCOL.md §7.4, §8, §9, §10) with parsing from and
//! encoding to `(type, body)` pairs.

use crate::model::{InsertAt, NewItem, Repeat};
use crate::wire::ErrorBody;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// Commands executed by a [`crate::backend::PlayerBackend`].
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCommand {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    Seek {
        position_ms: Option<u64>,
        delta_ms: Option<i64>,
    },
    Jump {
        uid: String,
    },
    Start {
        index: usize,
        position_ms: u64,
    },
    SetVolume {
        volume: Option<f64>,
        delta: Option<f64>,
    },
    SetMuted(bool),
    SetShuffle(bool),
    SetRepeat(Repeat),
    SetSpeed(f64),
    QueueInsert {
        at: InsertAt,
        items: Vec<NewItem>,
        if_version: Option<u64>,
    },
    QueueRemove {
        uids: Vec<String>,
        if_version: Option<u64>,
    },
    QueueMove {
        uid: String,
        to: usize,
        if_version: Option<u64>,
    },
    QueueClear {
        if_version: Option<u64>,
    },
    QueueReplace {
        items: Vec<NewItem>,
        start_index: usize,
        position_ms: u64,
        play: bool,
    },
}

impl PlayerCommand {
    /// True for commands that edit the queue (blocked during a transfer freeze).
    pub fn edits_queue(&self) -> bool {
        matches!(
            self,
            PlayerCommand::QueueInsert { .. }
                | PlayerCommand::QueueRemove { .. }
                | PlayerCommand::QueueMove { .. }
                | PlayerCommand::QueueClear { .. }
                | PlayerCommand::QueueReplace { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferRole {
    Source,
    Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceAction {
    #[default]
    Pause,
    Stop,
    None,
}

/// Request types with this prefix are passed to [`crate::backend::PlayerBackend::extension`].
pub const EXTENSION_PREFIX: &str = "hub.";
/// Namespaces handled by the backend: the hub (§16) and app requests
/// between the owner's devices (§17).
pub const EXTENSION_PREFIXES: &[&str] = &[EXTENSION_PREFIX, "sources."];

/// Every request the server understands.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// A namespaced request handled by the backend (`hub.*` PROTOCOL.md §16,
    /// `sources.*` §17).
    Extension {
        t: String,
        body: Value,
    },
    Ping {
        t0: i64,
    },
    Subscribe {
        since: Option<u64>,
    },
    Unsubscribe,
    DeviceInfo,
    QueueGet {
        offset: usize,
        limit: usize,
    },
    ArtGet {
        key: String,
        max_px: u32,
    },
    Player(PlayerCommand),
    /// `queue.replace` may carry a transfer ID; kept outside [`PlayerCommand`].
    ReplaceForTransfer {
        transfer_id: String,
        cmd: PlayerCommand,
    },
    TransferPrepare {
        transfer_id: String,
    },
    TransferCommitSource {
        transfer_id: String,
        action: SourceAction,
    },
    TransferCommitTarget {
        transfer_id: String,
        start_index: usize,
        position_ms: u64,
        play: bool,
        start_at_ms: Option<i64>,
    },
    TransferAbort {
        transfer_id: String,
        role: TransferRole,
        restore: bool,
    },
}

fn body<T: DeserializeOwned>(b: Value) -> Result<T, ErrorBody> {
    serde_json::from_value(b).map_err(|e| ErrorBody::bad_request(e.to_string()))
}

#[derive(Deserialize)]
struct SeekB {
    position_ms: Option<u64>,
    delta_ms: Option<i64>,
}
#[derive(Deserialize)]
struct VolB {
    volume: Option<f64>,
    delta: Option<f64>,
}
#[derive(Deserialize)]
struct UidB {
    uid: String,
}
#[derive(Deserialize)]
struct StartB {
    index: usize,
    #[serde(default)]
    position_ms: u64,
}
#[derive(Deserialize)]
struct InsertB {
    at: InsertAt,
    items: Vec<NewItem>,
    if_version: Option<u64>,
}
#[derive(Deserialize)]
struct RemoveB {
    uids: Vec<String>,
    if_version: Option<u64>,
}
#[derive(Deserialize)]
struct MoveB {
    uid: String,
    to: usize,
    if_version: Option<u64>,
}
#[derive(Deserialize)]
struct ClearB {
    if_version: Option<u64>,
}
#[derive(Deserialize)]
struct ReplaceB {
    items: Vec<NewItem>,
    #[serde(default)]
    start_index: usize,
    #[serde(default)]
    position_ms: u64,
    #[serde(default)]
    play: bool,
    transfer_id: Option<String>,
}
#[derive(Deserialize)]
struct CommitB {
    transfer_id: String,
    role: TransferRole,
    #[serde(default)]
    action: SourceAction,
    #[serde(default)]
    start_index: usize,
    #[serde(default)]
    position_ms: u64,
    #[serde(default = "yes")]
    play: bool,
    start_at_ms: Option<i64>,
}

fn yes() -> bool {
    true
}
#[derive(Deserialize)]
struct AbortB {
    transfer_id: String,
    role: TransferRole,
    #[serde(default)]
    restore: bool,
}

impl Request {
    /// Parses a request envelope's `t` and `b`.
    pub fn parse(t: &str, b: Value) -> Result<Request, ErrorBody> {
        use PlayerCommand as P;
        let flag = |b: Value, key: &str| -> Result<bool, ErrorBody> {
            b.get(key)
                .and_then(Value::as_bool)
                .ok_or_else(|| ErrorBody::bad_request(format!("missing bool {key}")))
        };
        Ok(match t {
            "sys.ping" => Request::Ping {
                t0: b.get("t0").and_then(Value::as_i64).unwrap_or(0),
            },
            "state.subscribe" => Request::Subscribe {
                since: b.get("since").and_then(Value::as_u64),
            },
            "state.unsubscribe" => Request::Unsubscribe,
            "device.info" => Request::DeviceInfo,
            "queue.get" => Request::QueueGet {
                offset: b.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize,
                limit: b
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(200)
                    .clamp(1, 1000) as usize,
            },
            "art.get" => Request::ArtGet {
                key: b
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ErrorBody::bad_request("missing key"))?
                    .to_owned(),
                max_px: b.get("max_px").and_then(Value::as_u64).unwrap_or(512) as u32,
            },
            "player.play" => Request::Player(P::Play),
            "player.pause" => Request::Player(P::Pause),
            "player.toggle" => Request::Player(P::Toggle),
            "player.stop" => Request::Player(P::Stop),
            "player.next" => Request::Player(P::Next),
            "player.previous" => Request::Player(P::Previous),
            "player.seek" => {
                let s: SeekB = body(b)?;
                if s.position_ms.is_none() == s.delta_ms.is_none() {
                    return Err(ErrorBody::bad_request(
                        "exactly one of position_ms, delta_ms",
                    ));
                }
                Request::Player(P::Seek {
                    position_ms: s.position_ms,
                    delta_ms: s.delta_ms,
                })
            }
            "player.jump" => Request::Player(P::Jump {
                uid: body::<UidB>(b)?.uid,
            }),
            "player.start" => {
                let s: StartB = body(b)?;
                Request::Player(P::Start {
                    index: s.index,
                    position_ms: s.position_ms,
                })
            }
            "player.set_volume" => {
                let v: VolB = body(b)?;
                if v.volume.is_none() == v.delta.is_none() {
                    return Err(ErrorBody::bad_request("exactly one of volume, delta"));
                }
                if v.volume.is_some_and(|x| !(0.0..=1.0).contains(&x)) {
                    return Err(ErrorBody::bad_request("volume out of range"));
                }
                Request::Player(P::SetVolume {
                    volume: v.volume,
                    delta: v.delta,
                })
            }
            "player.set_muted" => Request::Player(P::SetMuted(flag(b, "muted")?)),
            "player.set_shuffle" => Request::Player(P::SetShuffle(flag(b, "shuffle")?)),
            "player.set_repeat" => {
                let r = b
                    .get("repeat")
                    .cloned()
                    .ok_or_else(|| ErrorBody::bad_request("missing repeat"))?;
                Request::Player(P::SetRepeat(body(r)?))
            }
            "player.set_speed" => {
                let s = b
                    .get("speed")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| ErrorBody::bad_request("missing speed"))?;
                if !(0.25..=4.0).contains(&s) {
                    return Err(ErrorBody::bad_request("speed out of range"));
                }
                Request::Player(P::SetSpeed(s))
            }
            "queue.insert" => {
                let i: InsertB = body(b)?;
                Request::Player(P::QueueInsert {
                    at: i.at,
                    items: i.items,
                    if_version: i.if_version,
                })
            }
            "queue.remove" => {
                let r: RemoveB = body(b)?;
                Request::Player(P::QueueRemove {
                    uids: r.uids,
                    if_version: r.if_version,
                })
            }
            "queue.move" => {
                let m: MoveB = body(b)?;
                Request::Player(P::QueueMove {
                    uid: m.uid,
                    to: m.to,
                    if_version: m.if_version,
                })
            }
            "queue.clear" => Request::Player(P::QueueClear {
                if_version: body::<ClearB>(b)?.if_version,
            }),
            "queue.replace" => {
                let r: ReplaceB = body(b)?;
                if !r.items.is_empty() && r.start_index >= r.items.len() {
                    return Err(ErrorBody::bad_request("start_index out of range"));
                }
                let cmd = P::QueueReplace {
                    items: r.items,
                    start_index: r.start_index,
                    position_ms: r.position_ms,
                    play: r.play,
                };
                match r.transfer_id {
                    Some(transfer_id) => Request::ReplaceForTransfer { transfer_id, cmd },
                    None => Request::Player(cmd),
                }
            }
            "transfer.prepare" => Request::TransferPrepare {
                transfer_id: b
                    .get("transfer_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ErrorBody::bad_request("missing transfer_id"))?
                    .to_owned(),
            },
            "transfer.commit" => {
                let c: CommitB = body(b)?;
                match c.role {
                    TransferRole::Source => Request::TransferCommitSource {
                        transfer_id: c.transfer_id,
                        action: c.action,
                    },
                    TransferRole::Target => Request::TransferCommitTarget {
                        transfer_id: c.transfer_id,
                        start_index: c.start_index,
                        position_ms: c.position_ms,
                        play: c.play,
                        start_at_ms: c.start_at_ms,
                    },
                }
            }
            "transfer.abort" => {
                let a: AbortB = body(b)?;
                Request::TransferAbort {
                    transfer_id: a.transfer_id,
                    role: a.role,
                    restore: a.restore,
                }
            }
            ext if EXTENSION_PREFIXES.iter().any(|p| ext.starts_with(p)) => Request::Extension {
                t: ext.to_owned(),
                body: b,
            },
            other => return Err(ErrorBody::unsupported(other)),
        })
    }
}

impl PlayerCommand {
    /// Encodes the command as `(type, body)` for sending.
    pub fn to_wire(&self) -> (&'static str, Value) {
        use PlayerCommand as P;
        match self {
            P::Play => ("player.play", json!({})),
            P::Pause => ("player.pause", json!({})),
            P::Toggle => ("player.toggle", json!({})),
            P::Stop => ("player.stop", json!({})),
            P::Next => ("player.next", json!({})),
            P::Previous => ("player.previous", json!({})),
            P::Seek {
                position_ms,
                delta_ms,
            } => (
                "player.seek",
                strip_nulls(json!({"position_ms": position_ms, "delta_ms": delta_ms})),
            ),
            P::Jump { uid } => ("player.jump", json!({ "uid": uid })),
            P::Start { index, position_ms } => (
                "player.start",
                json!({"index": index, "position_ms": position_ms}),
            ),
            P::SetVolume { volume, delta } => (
                "player.set_volume",
                strip_nulls(json!({"volume": volume, "delta": delta})),
            ),
            P::SetMuted(m) => ("player.set_muted", json!({ "muted": m })),
            P::SetShuffle(s) => ("player.set_shuffle", json!({ "shuffle": s })),
            P::SetRepeat(r) => ("player.set_repeat", json!({ "repeat": r })),
            P::SetSpeed(s) => ("player.set_speed", json!({ "speed": s })),
            P::QueueInsert {
                at,
                items,
                if_version,
            } => (
                "queue.insert",
                strip_nulls(json!({"at": at, "items": items, "if_version": if_version})),
            ),
            P::QueueRemove { uids, if_version } => (
                "queue.remove",
                strip_nulls(json!({"uids": uids, "if_version": if_version})),
            ),
            P::QueueMove {
                uid,
                to,
                if_version,
            } => (
                "queue.move",
                strip_nulls(json!({"uid": uid, "to": to, "if_version": if_version})),
            ),
            P::QueueClear { if_version } => (
                "queue.clear",
                strip_nulls(json!({ "if_version": if_version })),
            ),
            P::QueueReplace {
                items,
                start_index,
                position_ms,
                play,
            } => (
                "queue.replace",
                json!({"items": items, "start_index": start_index, "position_ms": position_ms, "play": play}),
            ),
        }
    }
}

fn strip_nulls(mut v: Value) -> Value {
    if let Value::Object(m) = &mut v {
        m.retain(|_, x| !x.is_null());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ErrorCode;

    #[test]
    fn every_player_command_round_trips() {
        use PlayerCommand as P;
        let cmds = vec![
            P::Play,
            P::Pause,
            P::Toggle,
            P::Stop,
            P::Next,
            P::Previous,
            P::Seek {
                position_ms: Some(5),
                delta_ms: None,
            },
            P::Seek {
                position_ms: None,
                delta_ms: Some(-5),
            },
            P::Jump { uid: "q1".into() },
            P::Start {
                index: 2,
                position_ms: 9,
            },
            P::SetVolume {
                volume: Some(0.5),
                delta: None,
            },
            P::SetMuted(true),
            P::SetShuffle(true),
            P::SetRepeat(Repeat::One),
            P::SetSpeed(1.25),
            P::QueueInsert {
                at: InsertAt::Index(1),
                items: vec![],
                if_version: Some(3),
            },
            P::QueueRemove {
                uids: vec!["a".into()],
                if_version: None,
            },
            P::QueueMove {
                uid: "a".into(),
                to: 0,
                if_version: None,
            },
            P::QueueClear { if_version: None },
        ];
        for c in cmds {
            let (t, b) = c.to_wire();
            assert_eq!(
                Request::parse(t, b).unwrap(),
                Request::Player(c.clone()),
                "{t}"
            );
        }
    }

    #[test]
    fn invalid_bodies_are_bad_requests_and_unknown_types_unsupported() {
        let e = Request::parse("player.set_volume", json!({"volume": 2.0})).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadRequest);
        let e = Request::parse("player.seek", json!({})).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadRequest);
        let e = Request::parse("player.teleport", json!({})).unwrap_err();
        assert_eq!(e.code, ErrorCode::Unsupported);
    }

    #[test]
    fn replace_with_transfer_id_is_separated() {
        let r = Request::parse("queue.replace", json!({"items": [], "transfer_id": "x"})).unwrap();
        assert!(matches!(r, Request::ReplaceForTransfer { .. }));
    }
}
