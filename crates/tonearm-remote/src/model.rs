//! Shared-state data model (PROTOCOL.md §8) and a player-side queue that
//! produces the protocol's queue operations.

use crate::id::DeviceId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Playback {
    #[default]
    Stopped,
    Paused,
    Playing,
    Buffering,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

/// Position anchor: the position was `ms` at the player's clock `at_ms`,
/// advancing at `rate` × real time.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PositionAnchor {
    pub ms: u64,
    pub at_ms: i64,
    pub rate: f64,
}

impl PositionAnchor {
    /// Position at `player_now_ms` (a time on the player's clock), clamped to `duration_ms`.
    pub fn position_at(&self, player_now_ms: i64, duration_ms: Option<u64>) -> u64 {
        let elapsed = (player_now_ms - self.at_ms).max(0) as f64;
        let pos = (self.ms as f64 + elapsed * self.rate.max(0.0)).round() as u64;
        match duration_ms {
            Some(d) => pos.min(d),
            None => pos,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceRef {
    pub kind: String,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaHint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
}

impl MediaHint {
    fn is_empty(&self) -> bool {
        self.path.is_none() && self.isrc.is_none() && self.mbid.is_none()
    }
}

/// Portable reference to a media item (PROTOCOL.md §8.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRef {
    pub source: SourceRef,
    pub id: String,
    #[serde(default, skip_serializing_if = "MediaHint::is_empty")]
    pub hint: MediaHint,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ItemMeta {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unavailable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    User,
    Radio,
    Smartflow,
    #[serde(other)]
    Other,
}

/// An item to add to a queue (no `uid` yet).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewItem {
    pub media: MediaRef,
    pub meta: ItemMeta,
    #[serde(default)]
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueItem {
    pub uid: String,
    pub media: MediaRef,
    pub meta: ItemMeta,
    #[serde(default)]
    pub origin: Origin,
}

impl QueueItem {
    pub fn to_new_item(&self) -> NewItem {
        NewItem {
            media: self.media.clone(),
            meta: self.meta.clone(),
            origin: self.origin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Current {
    pub index: usize,
    pub item: QueueItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QueueInfo {
    pub version: u64,
    pub length: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputInfo {
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RendererInfo {
    pub kind: String,
    pub name: String,
}

/// Authoritative player state (PROTOCOL.md §8.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    pub version: u64,
    pub playback: Playback,
    pub position: PositionAnchor,
    pub volume: f64,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub speed: f64,
    pub current: Option<Current>,
    pub queue: QueueInfo,
    #[serde(default)]
    pub output: Option<OutputInfo>,
    #[serde(default)]
    pub renderer: Option<RendererInfo>,
}

impl Default for PlayerState {
    fn default() -> Self {
        PlayerState {
            version: 0,
            playback: Playback::Stopped,
            position: PositionAnchor::default(),
            volume: 1.0,
            muted: false,
            shuffle: false,
            repeat: Repeat::Off,
            speed: 1.0,
            current: None,
            queue: QueueInfo::default(),
            output: None,
            renderer: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamedPosition {
    Next,
    End,
}

/// Insertion point for `queue.insert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InsertAt {
    Index(usize),
    Named(NamedPosition),
}

/// Queue delta operation (PROTOCOL.md §8.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueueOp {
    Insert { at: usize, items: Vec<QueueItem> },
    Remove { uids: Vec<String> },
    Move { uid: String, to: usize },
    Clear,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuePage {
    pub version: u64,
    pub offset: usize,
    pub items: Vec<QueueItem>,
    pub total: usize,
}

/// `state.changed` body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateChanged {
    pub version: u64,
    pub base: u64,
    pub set: serde_json::Map<String, Value>,
}

/// `queue.changed` body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueChanged {
    pub version: u64,
    pub base: u64,
    pub ops: Vec<QueueOp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Phone,
    Tablet,
    Tv,
    Car,
    Desktop,
    Headless,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Player,
    Controller,
    /// Registry and relay for other instances (PROTOCOL.md §16).
    Hub,
    #[serde(other)]
    Other,
}

/// Device description sent in `session.welcome`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
    pub roles: Vec<Role>,
}

/// Player-side queue with stable uids and versioning. Every mutation returns
/// the operation to broadcast.
#[derive(Debug, Clone, Default)]
pub struct Queue {
    items: Vec<QueueItem>,
    version: u64,
    next_uid: u64,
    uid_prefix: String,
}

impl Queue {
    pub fn new(uid_prefix: impl Into<String>) -> Self {
        Queue {
            uid_prefix: uid_prefix.into(),
            ..Default::default()
        }
    }

    pub fn items(&self) -> &[QueueItem] {
        &self.items
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn index_of(&self, uid: &str) -> Option<usize> {
        self.items.iter().position(|i| i.uid == uid)
    }
    pub fn get(&self, index: usize) -> Option<&QueueItem> {
        self.items.get(index)
    }
    pub fn info(&self) -> QueueInfo {
        QueueInfo {
            version: self.version,
            length: self.items.len(),
        }
    }

    fn mint(&mut self, n: NewItem) -> QueueItem {
        self.next_uid += 1;
        QueueItem {
            uid: format!("{}{}", self.uid_prefix, self.next_uid),
            media: n.media,
            meta: n.meta,
            origin: n.origin,
        }
    }

    /// Resolves `at` against the current index (for `next`).
    pub fn resolve_at(&self, at: InsertAt, current: Option<usize>) -> usize {
        match at {
            InsertAt::Index(i) => i.min(self.items.len()),
            InsertAt::Named(NamedPosition::End) => self.items.len(),
            InsertAt::Named(NamedPosition::Next) => {
                current.map_or(0, |c| c + 1).min(self.items.len())
            }
        }
    }

    pub fn insert(&mut self, at: usize, items: Vec<NewItem>) -> QueueOp {
        let at = at.min(self.items.len());
        let minted: Vec<QueueItem> = items.into_iter().map(|n| self.mint(n)).collect();
        self.items.splice(at..at, minted.iter().cloned());
        self.version += 1;
        QueueOp::Insert { at, items: minted }
    }

    /// Removes the given uids (unknown uids are ignored). `None` if nothing changed.
    pub fn remove(&mut self, uids: &[String]) -> Option<QueueOp> {
        let before = self.items.len();
        self.items.retain(|i| !uids.contains(&i.uid));
        if self.items.len() == before {
            return None;
        }
        self.version += 1;
        Some(QueueOp::Remove {
            uids: uids.to_vec(),
        })
    }

    pub fn move_item(&mut self, uid: &str, to: usize) -> Option<QueueOp> {
        let from = self.index_of(uid)?;
        let item = self.items.remove(from);
        let to = to.min(self.items.len());
        self.items.insert(to, item);
        self.version += 1;
        Some(QueueOp::Move {
            uid: uid.to_owned(),
            to,
        })
    }

    pub fn clear(&mut self) -> QueueOp {
        self.items.clear();
        self.version += 1;
        QueueOp::Clear
    }

    /// Returns a page that fits within `byte_budget` of JSON (at least one item).
    pub fn page(&self, offset: usize, limit: usize, byte_budget: usize) -> QueuePage {
        let mut items = Vec::new();
        let mut size = 0usize;
        for item in self.items.iter().skip(offset).take(limit) {
            let len = serde_json::to_vec(item)
                .map(|v| v.len())
                .unwrap_or(usize::MAX)
                + 1;
            if !items.is_empty() && size + len > byte_budget {
                break;
            }
            size += len;
            items.push(item.clone());
        }
        QueuePage {
            version: self.version,
            offset,
            items,
            total: self.items.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn item(n: u32) -> NewItem {
        NewItem {
            media: MediaRef {
                source: SourceRef {
                    kind: "subsonic".into(),
                    server: "aa".into(),
                },
                id: format!("t{n}"),
                hint: MediaHint::default(),
            },
            meta: ItemMeta {
                title: format!("Track {n}"),
                duration_ms: Some(180_000),
                ..Default::default()
            },
            origin: Origin::User,
        }
    }

    #[test]
    fn position_extrapolates_and_clamps() {
        let a = PositionAnchor {
            ms: 10_000,
            at_ms: 1_000,
            rate: 1.0,
        };
        assert_eq!(a.position_at(3_000, None), 12_000);
        assert_eq!(a.position_at(500, None), 10_000); // never goes backwards
        assert_eq!(a.position_at(1_000_000, Some(60_000)), 60_000);
        let paused = PositionAnchor { rate: 0.0, ..a };
        assert_eq!(paused.position_at(9_999, None), 10_000);
        let fast = PositionAnchor { rate: 1.5, ..a };
        assert_eq!(fast.position_at(3_000, None), 13_000);
    }

    #[test]
    fn queue_uids_are_stable_and_ops_reported() {
        let mut q = Queue::new("q");
        let QueueOp::Insert { items, .. } = q.insert(0, vec![item(1), item(1), item(2)]) else {
            panic!()
        };
        assert_ne!(items[0].uid, items[1].uid, "duplicates get distinct uids");
        assert_eq!(q.version(), 1);
        let at = q.resolve_at(InsertAt::Named(NamedPosition::Next), Some(0));
        assert_eq!(at, 1);
        q.insert(at, vec![item(9)]);
        assert_eq!(q.get(1).unwrap().meta.title, "Track 9");
        let uid = q.get(0).unwrap().uid.clone();
        assert!(q.move_item(&uid, 99).is_some());
        assert_eq!(q.items().last().unwrap().uid, uid);
        assert!(q.remove(&["nope".into()]).is_none());
        assert!(q.remove(&[uid]).is_some());
        assert_eq!(q.len(), 3);
        assert_eq!(q.version(), 4);
    }

    #[test]
    fn pages_respect_byte_budget() {
        let mut q = Queue::new("q");
        q.insert(0, (0..500).map(item).collect());
        let p = q.page(0, 500, 10_000);
        assert!(!p.items.is_empty() && p.items.len() < 500);
        assert!(serde_json::to_vec(&p.items).unwrap().len() <= 10_000 + 2);
        let next = q.page(p.items.len(), 500, crate::wire::PAGE_BUDGET);
        assert_eq!(next.offset, p.items.len());
        assert_eq!(next.total, 500);
    }

    #[test]
    fn insert_at_serialises_as_index_or_name() {
        assert_eq!(
            serde_json::to_string(&InsertAt::Named(NamedPosition::End)).unwrap(),
            "\"end\""
        );
        assert_eq!(
            serde_json::from_str::<InsertAt>("3").unwrap(),
            InsertAt::Index(3)
        );
    }
}
