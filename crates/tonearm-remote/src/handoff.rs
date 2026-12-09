//! Controller-orchestrated playback transfer (PROTOCOL.md §10).

use crate::client::Session;
use crate::error::{RemoteError, Result};
use crate::model::{InsertAt, NamedPosition, NewItem, Playback, PlayerState};
use crate::replica::fetch_queue;
use crate::request::{PlayerCommand, SourceAction};
use data_encoding::BASE32_NOPAD;
use rand::RngCore;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct TransferOptions {
    pub source_action: SourceAction,
    /// JSON byte budget per request chunk (must stay below the frame limit).
    pub chunk_budget: usize,
}

impl Default for TransferOptions {
    fn default() -> Self {
        TransferOptions {
            source_action: SourceAction::Pause,
            chunk_budget: 48_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransferReport {
    pub transfer_id: String,
    pub items: usize,
    /// Target-side uids of items the target could not resolve.
    pub unresolved: Vec<String>,
    pub start_index: usize,
    pub position_ms: u64,
    pub playing: bool,
}

fn new_transfer_id() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    BASE32_NOPAD.encode(&b).to_ascii_lowercase()
}

fn chunks(items: Vec<NewItem>, budget: usize) -> Vec<Vec<NewItem>> {
    let mut out = vec![Vec::new()];
    let mut size = 0;
    for it in items {
        let len = serde_json::to_vec(&it).map(|v| v.len()).unwrap_or(budget) + 1;
        if size + len > budget && !out.last().expect("non-empty").is_empty() {
            out.push(Vec::new());
            size = 0;
        }
        size += len;
        out.last_mut().expect("non-empty").push(it);
    }
    out
}

fn unresolved(v: &Value) -> Vec<String> {
    v.get("unresolved")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Moves playback from `source` to `target`. On failure both sides are told to abort.
pub async fn transfer(
    source: &Session,
    target: &Session,
    opts: &TransferOptions,
) -> Result<TransferReport> {
    for s in [source, target] {
        if !s.welcome().has("transfer") {
            return Err(RemoteError::Rejected(format!(
                "{} does not support transfer",
                s.peer_id()
            )));
        }
    }
    let id = new_transfer_id();
    match run(source, target, opts, &id).await {
        Ok(r) => Ok(r),
        Err(e) => {
            let _ = target
                .request(
                    "transfer.abort",
                    json!({"transfer_id": id, "role": "target", "restore": true}),
                )
                .await;
            let _ = source
                .request(
                    "transfer.abort",
                    json!({"transfer_id": id, "role": "source"}),
                )
                .await;
            Err(e)
        }
    }
}

async fn run(
    source: &Session,
    target: &Session,
    opts: &TransferOptions,
    id: &str,
) -> Result<TransferReport> {
    let prep = source
        .request(
            "transfer.prepare",
            json!({"transfer_id": id, "role": "source"}),
        )
        .await?;
    let state: PlayerState =
        serde_json::from_value(prep.get("state").cloned().unwrap_or_default())?;
    let (_, items) = fetch_queue(source).await?;
    if items.is_empty() {
        return Err(RemoteError::Rejected("source queue is empty".into()));
    }
    let start_index = state
        .current
        .as_ref()
        .map_or(0, |c| c.index)
        .min(items.len() - 1);
    let n = items.len();
    let mut parts = chunks(
        items.iter().map(|i| i.to_new_item()).collect(),
        opts.chunk_budget,
    )
    .into_iter();

    let first = parts.next().unwrap_or_default();
    let r = target
        .request(
            "queue.replace",
            json!({"items": first, "start_index": 0, "position_ms": 0, "play": false, "transfer_id": id}),
        )
        .await?;
    let mut missing = unresolved(&r);
    for part in parts {
        let cmd = PlayerCommand::QueueInsert {
            at: InsertAt::Named(NamedPosition::End),
            items: part,
            if_version: None,
        };
        missing.extend(unresolved(&target.command(&cmd).await?));
    }

    let playing = state.playback == Playback::Playing;
    let duration = state.current.as_ref().and_then(|c| c.item.meta.duration_ms);
    let position_ms = if playing {
        state.position.position_at(source.player_now_ms(), duration)
    } else {
        state.position.ms
    };
    target
        .request(
            "transfer.commit",
            json!({"transfer_id": id, "role": "target", "start_index": start_index,
                   "position_ms": position_ms, "play": playing}),
        )
        .await?;
    source
        .request(
            "transfer.commit",
            json!({"transfer_id": id, "role": "source", "action": opts.source_action}),
        )
        .await?;
    Ok(TransferReport {
        transfer_id: id.to_owned(),
        items: n,
        unresolved: missing,
        start_index,
        position_ms,
        playing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemMeta, MediaHint, MediaRef, Origin, SourceRef};

    #[test]
    fn chunks_respect_budget_and_keep_order() {
        let items: Vec<NewItem> = (0..300)
            .map(|n| NewItem {
                media: MediaRef {
                    source: SourceRef {
                        kind: "local".into(),
                        server: "s".into(),
                    },
                    id: n.to_string(),
                    hint: MediaHint::default(),
                },
                meta: ItemMeta {
                    title: "x".repeat(100),
                    ..Default::default()
                },
                origin: Origin::User,
            })
            .collect();
        let c = chunks(items.clone(), 5_000);
        assert!(c.len() > 1);
        assert!(
            c.iter()
                .all(|p| serde_json::to_vec(p).unwrap().len() <= 5_000 + 2)
        );
        assert_eq!(c.concat(), items);
        assert_eq!(new_transfer_id().len(), 26);
    }
}
