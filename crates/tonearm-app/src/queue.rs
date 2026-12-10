//! The play queue (A03 §3): items in their original order, an optional
//! shuffled play order, the current position and the repeat mode.
//!
//! * Shuffle keeps the original order, so turning it off restores it with the
//!   current item unchanged.
//! * Items carry stable `uid`s (PROTOCOL.md §8.3); every edit returns the
//!   protocol delta operations, expressed in **play order**.
//! * Pure data structure: no I/O, no engine.

use rand::Rng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use tonearm_library::StoredQueue;
use tonearm_remote::model::{InsertAt, NamedPosition, NewItem, QueueItem, QueueOp, Repeat};

/// Above this many items an insert is announced as `reset` (frame size limit).
const MAX_INSERT_OP_ITEMS: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct PlayQueue {
    /// Original order.
    items: Vec<QueueItem>,
    /// Play order while shuffled: indices into `items`.
    order: Option<Vec<usize>>,
    /// Current play position.
    current: Option<usize>,
    repeat: Repeat,
    version: u64,
    next_uid: u64,
    uid_prefix: String,
}

/// What [`PlayQueue::remove`] did to the current item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    /// No item matched.
    Nothing,
    /// Items were removed; the current item stays.
    Other,
    /// The current item was removed; the item after it is now current.
    CurrentReplaced,
    /// The current item was removed and nothing followed it.
    CurrentEnded,
}

/// Queue fields kept in the saved state document.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SavedState {
    pub current: Option<usize>,
    pub position_ms: u64,
    pub repeat: Repeat,
    pub next_uid: u64,
}

impl PlayQueue {
    pub fn new(uid_prefix: impl Into<String>) -> Self {
        PlayQueue {
            items: Vec::new(),
            order: None,
            current: None,
            repeat: Repeat::Off,
            version: 0,
            next_uid: 0,
            uid_prefix: uid_prefix.into(),
        }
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
    pub fn repeat(&self) -> Repeat {
        self.repeat
    }
    pub fn set_repeat(&mut self, r: Repeat) {
        self.repeat = r;
    }
    pub fn shuffled(&self) -> bool {
        self.order.is_some()
    }
    /// Current play position.
    pub fn current(&self) -> Option<usize> {
        self.current
    }

    fn orig(&self, play: usize) -> usize {
        match &self.order {
            Some(o) => o[play],
            None => play,
        }
    }

    /// Item at play position `k`.
    pub fn at(&self, k: usize) -> Option<&QueueItem> {
        (k < self.items.len()).then(|| &self.items[self.orig(k)])
    }

    pub fn current_item(&self) -> Option<&QueueItem> {
        self.current.and_then(|k| self.at(k))
    }

    /// Play position of `uid`.
    pub fn index_of(&self, uid: &str) -> Option<usize> {
        let i = self.items.iter().position(|it| it.uid == uid)?;
        match &self.order {
            Some(o) => o.iter().position(|&x| x == i),
            None => Some(i),
        }
    }

    /// Items in play order.
    pub fn play_items(&self) -> impl Iterator<Item = &QueueItem> {
        (0..self.items.len()).map(|k| &self.items[self.orig(k)])
    }

    /// Items in their original (unshuffled) order.
    pub fn original_items(&self) -> &[QueueItem] {
        &self.items
    }

    /// Moves the current position. Returns false if `k` is out of range.
    pub fn set_current(&mut self, k: usize) -> bool {
        if k < self.items.len() {
            self.current = Some(k);
            true
        } else {
            false
        }
    }

    /// The play position after the current one, following the repeat mode.
    /// `auto` is true for the natural end of a track (repeat-one repeats it);
    /// a manual "next" always moves on.
    pub fn next_index(&self, auto: bool) -> Option<usize> {
        self.next_after(self.current?, auto)
    }

    /// Like [`PlayQueue::next_index`], from play position `cur`.
    pub fn next_after(&self, cur: usize, auto: bool) -> Option<usize> {
        if cur >= self.items.len() {
            return None;
        }
        if auto && self.repeat == Repeat::One {
            return Some(cur);
        }
        if cur + 1 < self.items.len() {
            Some(cur + 1)
        } else if self.repeat != Repeat::Off {
            Some(0)
        } else {
            None
        }
    }

    /// The play position before the current one (wraps with repeat, else stays at 0).
    pub fn previous_index(&self) -> Option<usize> {
        let cur = self.current?;
        if cur > 0 {
            Some(cur - 1)
        } else if self.repeat != Repeat::Off {
            Some(self.items.len() - 1)
        } else {
            Some(0)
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

    fn bump(&mut self) {
        self.version += 1;
    }

    fn insert_op(at: usize, items: Vec<QueueItem>) -> QueueOp {
        if items.len() > MAX_INSERT_OP_ITEMS {
            QueueOp::Reset
        } else {
            QueueOp::Insert { at, items }
        }
    }

    /// Replaces the whole queue and makes `start` (an index into `items`) current.
    /// With `shuffle`, the start item plays first and the rest follow in random order.
    pub fn replace(
        &mut self,
        items: Vec<NewItem>,
        start: usize,
        shuffle: bool,
        rng: &mut impl Rng,
    ) -> Vec<QueueOp> {
        self.items = items.into_iter().map(|n| self.mint(n)).collect();
        self.order = None;
        self.current = None;
        if !self.items.is_empty() {
            let start = start.min(self.items.len() - 1);
            self.current = Some(start);
            if shuffle {
                self.shuffle_from(start, rng);
            }
        }
        self.bump();
        vec![QueueOp::Reset]
    }

    /// Inserts items; returns the minted items and the delta.
    pub fn insert(&mut self, at: InsertAt, items: Vec<NewItem>) -> (Vec<QueueItem>, Vec<QueueOp>) {
        if items.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let len = self.items.len();
        let play_at = match at {
            InsertAt::Index(i) => i.min(len),
            InsertAt::Named(NamedPosition::End) => len,
            InsertAt::Named(NamedPosition::Next) => self.current.map_or(0, |c| c + 1).min(len),
        };
        // Position in the original order: "next" goes right after the current
        // item; otherwise before the item now at `play_at` (or at the end).
        let orig_at = match (&self.order, at) {
            (None, _) => play_at,
            (Some(_), InsertAt::Named(NamedPosition::Next)) => {
                self.current.map_or(0, |c| self.orig(c) + 1)
            }
            (Some(_), _) if play_at < len => self.orig(play_at),
            (Some(_), _) => len,
        };
        let minted: Vec<QueueItem> = items.into_iter().map(|n| self.mint(n)).collect();
        let n = minted.len();
        self.items.splice(orig_at..orig_at, minted.iter().cloned());
        if let Some(order) = &mut self.order {
            for i in order.iter_mut() {
                if *i >= orig_at {
                    *i += n;
                }
            }
            order.splice(play_at..play_at, orig_at..orig_at + n);
        }
        if let Some(c) = &mut self.current
            && *c >= play_at
        {
            *c += n;
        }
        if self.current.is_none() {
            self.current = Some(0);
        }
        self.bump();
        let op = Self::insert_op(play_at, minted.clone());
        (minted, vec![op])
    }

    /// Removes items by uid. When the current item goes, the current position
    /// moves to the item that followed it ([`Removed::CurrentReplaced`]) or, if
    /// none did, to the new last item ([`Removed::CurrentEnded`]).
    pub fn remove(&mut self, uids: &[String]) -> (Vec<QueueOp>, Removed) {
        let gone: Vec<bool> = self.items.iter().map(|i| uids.contains(&i.uid)).collect();
        if !gone.iter().any(|g| *g) {
            return (Vec::new(), Removed::Nothing);
        }
        let current_removed = self.current.is_some_and(|c| gone[self.orig(c)]);
        // New current: number of surviving play positions before the old one.
        let new_current = self
            .current
            .map(|c| (0..c).filter(|&k| !gone[self.orig(k)]).count());
        // Remap original indices.
        let mut remap = vec![usize::MAX; self.items.len()];
        let mut j = 0;
        for (i, g) in gone.iter().enumerate() {
            if !g {
                remap[i] = j;
                j += 1;
            }
        }
        if let Some(order) = &mut self.order {
            *order = order
                .iter()
                .filter(|&&i| !gone[i])
                .map(|&i| remap[i])
                .collect();
        }
        let mut k = 0;
        self.items.retain(|_| {
            k += 1;
            !gone[k - 1]
        });
        let followed = new_current.is_some_and(|c| c < self.items.len());
        self.current = match new_current {
            _ if self.items.is_empty() => None,
            Some(c) => Some(c.min(self.items.len() - 1)),
            None => None,
        };
        self.bump();
        let outcome = match (current_removed, followed) {
            (false, _) => Removed::Other,
            (true, true) => Removed::CurrentReplaced,
            (true, false) => Removed::CurrentEnded,
        };
        (
            vec![QueueOp::Remove {
                uids: uids.to_vec(),
            }],
            outcome,
        )
    }

    /// Moves an item to play position `to`. While shuffled only the play order changes.
    pub fn move_item(&mut self, uid: &str, to: usize) -> Vec<QueueOp> {
        let Some(from) = self.index_of(uid) else {
            return Vec::new();
        };
        let to = to.min(self.items.len() - 1);
        let current_uid = self.current_item().map(|i| i.uid.clone());
        match &mut self.order {
            Some(order) => {
                let v = order.remove(from);
                order.insert(to, v);
            }
            None => {
                let v = self.items.remove(from);
                self.items.insert(to, v);
            }
        }
        if let Some(u) = current_uid {
            self.current = self.index_of(&u);
        }
        self.bump();
        vec![QueueOp::Move {
            uid: uid.to_owned(),
            to,
        }]
    }

    pub fn clear(&mut self) -> Vec<QueueOp> {
        self.items.clear();
        self.order = None;
        self.current = None;
        self.bump();
        vec![QueueOp::Clear]
    }

    fn shuffle_from(&mut self, first: usize, rng: &mut impl Rng) {
        let mut rest: Vec<usize> = (0..self.items.len()).filter(|&i| i != first).collect();
        rest.shuffle(rng);
        let mut order = Vec::with_capacity(self.items.len());
        order.push(first);
        order.extend(rest);
        self.order = Some(order);
        self.current = Some(0);
    }

    /// Turns shuffle on (the current item plays first, the rest in random order)
    /// or off (the original order returns, the current item stays current).
    pub fn set_shuffle(&mut self, on: bool, rng: &mut impl Rng) -> Vec<QueueOp> {
        if on == self.shuffled() || self.items.is_empty() {
            if self.items.is_empty() {
                self.order = None;
            }
            return Vec::new();
        }
        if on {
            let first = self.current.map_or(0, |c| self.orig(c));
            self.shuffle_from(first, rng);
        } else {
            self.current = self.current.map(|c| self.orig(c));
            self.order = None;
        }
        self.bump();
        vec![QueueOp::Reset]
    }

    /// Serialises the queue for the library (position supplied by the player).
    pub fn to_stored(&self, id: Option<i64>, position_ms: u64) -> StoredQueue {
        StoredQueue {
            id,
            name: String::new(),
            state: serde_json::to_value(self.saved_state(position_ms)).unwrap_or_default(),
            items: self
                .items
                .iter()
                .map(|i| serde_json::to_value(i).unwrap_or_default())
                .collect(),
            play_order: self
                .order
                .as_ref()
                .map(|o| o.iter().map(|&i| i as u32).collect()),
        }
    }

    pub fn saved_state(&self, position_ms: u64) -> SavedState {
        SavedState {
            current: self.current,
            position_ms,
            repeat: self.repeat,
            next_uid: self.next_uid,
        }
    }

    /// Rebuilds a queue saved with [`PlayQueue::to_stored`]. Items that no longer
    /// parse are dropped. Returns the queue and the saved position.
    pub fn from_stored(uid_prefix: &str, s: &StoredQueue) -> (Self, u64) {
        let st: SavedState = serde_json::from_value(s.state.clone()).unwrap_or_default();
        let parsed: Vec<Option<QueueItem>> = s
            .items
            .iter()
            .map(|v| serde_json::from_value(v.clone()).ok())
            .collect();
        let mut remap = vec![None; parsed.len()];
        let mut items = Vec::new();
        for (i, p) in parsed.into_iter().enumerate() {
            if let Some(item) = p {
                remap[i] = Some(items.len());
                items.push(item);
            }
        }
        let order = s.play_order.as_ref().map(|o| {
            o.iter()
                .filter_map(|&i| remap.get(i as usize).copied().flatten())
                .collect::<Vec<_>>()
        });
        let max_uid = items
            .iter()
            .filter_map(|i| i.uid.strip_prefix(uid_prefix)?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        let len = items.len();
        let q = PlayQueue {
            items,
            order: order.filter(|o| o.len() == len && len > 0),
            current: st.current.filter(|&c| c < len).or((len > 0).then_some(0)),
            repeat: st.repeat,
            version: 1,
            next_uid: st.next_uid.max(max_uid),
            uid_prefix: uid_prefix.to_owned(),
        };
        (q, st.position_ms)
    }
}
