//! Controller-side replicas of a player's state and queue (PROTOCOL.md §8).

use crate::client::{Event, Session};
use crate::error::{RemoteError, Result};
use crate::model::{PlayerState, QueueChanged, QueueItem, QueueOp, QueuePage, StateChanged};
use serde_json::{Value, json};

/// Result of applying an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    Applied,
    /// Older than what we have; dropped.
    Stale,
    /// The update does not follow our version: re-subscribe or re-fetch.
    Resync,
}

#[derive(Debug, Clone, Default)]
pub struct StateReplica {
    state: Option<PlayerState>,
}

impl StateReplica {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn state(&self) -> Option<&PlayerState> {
        self.state.as_ref()
    }
    pub fn version(&self) -> Option<u64> {
        self.state.as_ref().map(|s| s.version)
    }
    pub fn set(&mut self, s: PlayerState) {
        self.state = Some(s);
    }

    pub fn apply(&mut self, c: &StateChanged) -> Apply {
        let Some(cur) = self.state.as_ref() else {
            return self.try_full(c);
        };
        if c.version <= cur.version {
            return Apply::Stale;
        }
        if c.base != cur.version {
            return self.try_full(c);
        }
        let mut v = match serde_json::to_value(cur) {
            Ok(Value::Object(m)) => m,
            _ => return Apply::Resync,
        };
        for (k, val) in &c.set {
            v.insert(k.clone(), val.clone());
        }
        v.insert("version".into(), json!(c.version));
        match serde_json::from_value(Value::Object(v)) {
            Ok(s) => {
                self.state = Some(s);
                Apply::Applied
            }
            Err(_) => Apply::Resync,
        }
    }

    /// A `set` that carries a complete state can be applied regardless of `base`.
    fn try_full(&mut self, c: &StateChanged) -> Apply {
        let mut m = c.set.clone();
        m.insert("version".into(), json!(c.version));
        match serde_json::from_value::<PlayerState>(Value::Object(m)) {
            Ok(s) => {
                self.state = Some(s);
                Apply::Applied
            }
            Err(_) => Apply::Resync,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct QueueReplica {
    version: Option<u64>,
    items: Vec<QueueItem>,
    total: usize,
}

impl QueueReplica {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn items(&self) -> &[QueueItem] {
        &self.items
    }
    pub fn version(&self) -> Option<u64> {
        self.version
    }
    pub fn is_complete(&self) -> bool {
        self.version.is_some() && self.items.len() == self.total
    }
    pub fn set(&mut self, version: u64, items: Vec<QueueItem>) {
        self.total = items.len();
        self.items = items;
        self.version = Some(version);
    }

    pub fn apply_page(&mut self, p: &QueuePage) -> Apply {
        if p.offset == 0 {
            self.items.clear();
            self.version = Some(p.version);
        } else if self.version != Some(p.version) || p.offset != self.items.len() {
            return Apply::Resync;
        }
        self.items.extend(p.items.iter().cloned());
        self.total = p.total;
        Apply::Applied
    }

    pub fn apply_changed(&mut self, c: &QueueChanged) -> Apply {
        let Some(v) = self.version else {
            return Apply::Resync;
        };
        if c.version <= v && c.base != 0 {
            return Apply::Stale;
        }
        if c.base != v {
            return Apply::Resync;
        }
        for op in &c.ops {
            match op {
                QueueOp::Insert { at, items } => {
                    let at = (*at).min(self.items.len());
                    self.items.splice(at..at, items.iter().cloned());
                }
                QueueOp::Remove { uids } => self.items.retain(|i| !uids.contains(&i.uid)),
                QueueOp::Move { uid, to } => {
                    let Some(from) = self.items.iter().position(|i| &i.uid == uid) else {
                        return Apply::Resync;
                    };
                    let it = self.items.remove(from);
                    let to = (*to).min(self.items.len());
                    self.items.insert(to, it);
                }
                QueueOp::Clear => self.items.clear(),
                QueueOp::Reset => {
                    self.version = None;
                    return Apply::Resync;
                }
            }
        }
        self.total = self.items.len();
        self.version = Some(c.version);
        Apply::Applied
    }
}

/// Reads the whole queue with `queue.get`, retrying if it changes mid-read.
pub async fn fetch_queue(session: &Session) -> Result<(u64, Vec<QueueItem>)> {
    for _ in 0..3 {
        let mut items = Vec::new();
        let mut version = None;
        let mut consistent = true;
        loop {
            let page: QueuePage = serde_json::from_value(
                session
                    .request("queue.get", json!({"offset": items.len(), "limit": 500}))
                    .await?,
            )?;
            if *version.get_or_insert(page.version) != page.version {
                consistent = false;
                break;
            }
            let n = page.items.len();
            items.extend(page.items);
            if n == 0 || items.len() >= page.total {
                break;
            }
        }
        if consistent {
            return Ok((version.unwrap_or(0), items));
        }
    }
    Err(RemoteError::Protocol(
        "queue kept changing while reading".into(),
    ))
}

/// Both replicas plus subscription handling: feed it every event of a session.
#[derive(Debug, Clone, Default)]
pub struct PlayerMirror {
    pub state: StateReplica,
    pub queue: QueueReplica,
}

impl PlayerMirror {
    /// Subscribes from scratch and loads the full state and queue.
    pub async fn subscribe(&mut self, session: &Session) -> Result<()> {
        let r = session
            .request("state.subscribe", json!({ "since": Value::Null }))
            .await?;
        if let Some(s) = r.get("state") {
            self.state.set(serde_json::from_value(s.clone())?);
        }
        let (v, items) = fetch_queue(session).await?;
        self.queue.set(v, items);
        Ok(())
    }

    /// Applies one event. Returns `Resync` when the caller should call [`PlayerMirror::subscribe`] again.
    pub fn on_event(&mut self, ev: &Event) -> Apply {
        match ev.t.as_str() {
            "state.changed" => match serde_json::from_value::<StateChanged>(ev.b.clone()) {
                Ok(c) => self.state.apply(&c),
                Err(_) => Apply::Resync,
            },
            "queue.changed" => match serde_json::from_value::<QueueChanged>(ev.b.clone()) {
                Ok(c) => self.queue.apply_changed(&c),
                Err(_) => Apply::Resync,
            },
            "queue.page" => match serde_json::from_value::<QueuePage>(ev.b.clone()) {
                // Pages after subscribe may duplicate what fetch_queue loaded.
                Ok(p) if Some(p.version) == self.queue.version() && self.queue.is_complete() => {
                    Apply::Stale
                }
                Ok(p) => self.queue.apply_page(&p),
                Err(_) => Apply::Resync,
            },
            _ => Apply::Stale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemMeta, MediaHint, MediaRef, NewItem, Origin, SourceRef};
    use crate::model::{Playback, Queue};

    fn new_item(n: u32) -> NewItem {
        NewItem {
            media: MediaRef {
                source: SourceRef {
                    kind: "local".into(),
                    server: "x".into(),
                },
                id: n.to_string(),
                hint: MediaHint::default(),
            },
            meta: ItemMeta {
                title: n.to_string(),
                ..Default::default()
            },
            origin: Origin::User,
        }
    }

    #[test]
    fn state_replica_merges_and_detects_gaps() {
        let mut r = StateReplica::new();
        r.set(PlayerState {
            version: 5,
            ..Default::default()
        });
        let mut set = serde_json::Map::new();
        set.insert("playback".into(), json!("playing"));
        assert_eq!(
            r.apply(&StateChanged {
                version: 6,
                base: 5,
                set: set.clone()
            }),
            Apply::Applied
        );
        assert_eq!(r.state().unwrap().playback, Playback::Playing);
        assert_eq!(
            r.apply(&StateChanged {
                version: 6,
                base: 5,
                set: set.clone()
            }),
            Apply::Stale
        );
        assert_eq!(
            r.apply(&StateChanged {
                version: 9,
                base: 8,
                set
            }),
            Apply::Resync
        );
        // A full state is accepted even across a gap.
        let full = match serde_json::to_value(PlayerState {
            volume: 0.3,
            ..Default::default()
        })
        .unwrap()
        {
            Value::Object(m) => m,
            _ => unreachable!(),
        };
        assert_eq!(
            r.apply(&StateChanged {
                version: 12,
                base: 0,
                set: full
            }),
            Apply::Applied
        );
        assert_eq!(r.version(), Some(12));
        assert!((r.state().unwrap().volume - 0.3).abs() < 1e-9);
    }

    #[test]
    fn queue_replica_follows_player_queue() {
        let mut q = Queue::new("u");
        let mut rep = QueueReplica::new();
        q.insert(0, (0..5).map(new_item).collect());
        rep.apply_page(&q.page(0, 3, usize::MAX));
        assert!(!rep.is_complete());
        rep.apply_page(&q.page(3, 3, usize::MAX));
        assert!(rep.is_complete());

        let mut changes = Vec::new();
        let base = q.version();
        changes.push(q.insert(1, vec![new_item(9)]));
        let uid = q.get(0).unwrap().uid.clone();
        changes.push(q.move_item(&uid, 3).unwrap());
        changes.push(q.remove(&[q.get(2).unwrap().uid.clone()]).unwrap());
        // Each mutation bumps the version by one; send them as one batch.
        let c = QueueChanged {
            version: q.version(),
            base,
            ops: changes,
        };
        assert_eq!(rep.apply_changed(&c), Apply::Applied);
        assert_eq!(rep.items(), q.items());
        assert_eq!(
            rep.apply_changed(&QueueChanged {
                version: 99,
                base: 50,
                ops: vec![]
            }),
            Apply::Resync
        );
        let mut rep2 = rep.clone();
        assert_eq!(
            rep2.apply_changed(&QueueChanged {
                version: q.version() + 1,
                base: q.version(),
                ops: vec![QueueOp::Reset]
            }),
            Apply::Resync
        );
    }
}
