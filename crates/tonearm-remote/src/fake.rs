//! An in-memory player backend. It keeps a correct state machine (queue,
//! current item, position anchor, modes) without producing audio. Used by the
//! conformance tests and the `remote-demo` example; the real app implements
//! [`PlayerBackend`] on top of its playback engine.

use crate::backend::{BackendEvent, PlayerBackend};
use crate::model::{
    Current, NewItem, Playback, PlayerState, PositionAnchor, Queue, QueueChanged, QueueOp,
    QueuePage, Repeat, StateChanged,
};
use crate::now_ms;
use crate::request::PlayerCommand;
use crate::wire::{ErrorBody, ErrorCode};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

#[derive(Debug)]
struct Inner {
    state: PlayerState,
    queue: Queue,
    current: Option<usize>,
}

/// See module docs.
#[derive(Debug)]
pub struct FakePlayer {
    inner: Mutex<Inner>,
    events: broadcast::Sender<BackendEvent>,
    unresolvable_servers: Mutex<HashSet<String>>,
}

impl FakePlayer {
    pub fn new(uid_prefix: &str) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(FakePlayer {
            inner: Mutex::new(Inner {
                state: PlayerState::default(),
                queue: Queue::new(uid_prefix),
                current: None,
            }),
            events,
            unresolvable_servers: Mutex::new(HashSet::new()),
        })
    }

    /// Items whose `media.source.server` equals `server` are marked unavailable.
    pub fn set_unresolvable_server(&self, server: &str) {
        self.unresolvable_servers
            .lock()
            .unwrap()
            .insert(server.to_owned());
    }

    /// Applies a command as if the local user did it (no session involved).
    pub fn apply_local(&self, cmd: PlayerCommand) -> Result<Value, ErrorBody> {
        self.run(cmd)
    }

    /// Current state and queue items.
    pub fn snapshot(&self) -> (PlayerState, Vec<crate::model::QueueItem>) {
        let g = self.inner.lock().unwrap();
        (g.state.clone(), g.queue.items().to_vec())
    }

    fn now_pos(s: &PlayerState) -> u64 {
        let dur = s.current.as_ref().and_then(|c| c.item.meta.duration_ms);
        s.position.position_at(now_ms(), dur)
    }

    fn anchor(s: &mut PlayerState, ms: u64) {
        let rate = if s.playback == Playback::Playing {
            s.speed
        } else {
            0.0
        };
        s.position = PositionAnchor {
            ms,
            at_ms: now_ms(),
            rate,
        };
    }

    fn sync_current(g: &mut Inner) {
        g.state.current = g.current.and_then(|i| {
            g.queue.get(i).map(|item| Current {
                index: i,
                item: item.clone(),
            })
        });
        g.state.queue = g.queue.info();
    }

    /// Bumps the state version and broadcasts the listed fields.
    fn emit_state(&self, g: &mut Inner, fields: &[&str]) {
        let base = g.state.version;
        g.state.version += 1;
        let full = match serde_json::to_value(&g.state) {
            Ok(Value::Object(m)) => m,
            _ => return,
        };
        let set = fields
            .iter()
            .filter_map(|f| full.get(*f).map(|v| ((*f).to_owned(), v.clone())))
            .collect();
        let _ = self.events.send(BackendEvent::State(StateChanged {
            version: g.state.version,
            base,
            set,
        }));
    }

    fn emit_queue(&self, base: u64, version: u64, ops: Vec<QueueOp>) {
        let _ = self
            .events
            .send(BackendEvent::Queue(QueueChanged { version, base, ops }));
    }

    fn mark(&self, items: Vec<NewItem>) -> Vec<NewItem> {
        let bad = self.unresolvable_servers.lock().unwrap();
        items
            .into_iter()
            .map(|mut i| {
                if bad.contains(&i.media.source.server) {
                    i.meta.unavailable = true;
                }
                i
            })
            .collect()
    }

    fn check_version(g: &Inner, if_version: Option<u64>) -> Result<(), ErrorBody> {
        match if_version {
            Some(v) if v != g.queue.version() => Err(ErrorBody::conflict(g.queue.version())),
            _ => Ok(()),
        }
    }

    fn inserted_result(op: &QueueOp) -> Value {
        match op {
            QueueOp::Insert { items, .. } => json!({
                "uids": items.iter().map(|i| &i.uid).collect::<Vec<_>>(),
                "unresolved": items.iter().filter(|i| i.meta.unavailable).map(|i| &i.uid).collect::<Vec<_>>(),
            }),
            _ => json!({}),
        }
    }

    fn set_index(&self, g: &mut Inner, index: usize, position_ms: u64, play: bool) {
        g.current = Some(index);
        g.state.playback = if play {
            Playback::Playing
        } else {
            Playback::Paused
        };
        Self::sync_current(g);
        Self::anchor(&mut g.state, position_ms);
        self.emit_state(g, &["playback", "position", "current"]);
    }

    fn step(&self, g: &mut Inner, forward: bool) {
        let len = g.queue.len();
        let Some(cur) = g.current else { return };
        let next = if forward {
            if cur + 1 < len {
                Some(cur + 1)
            } else if g.state.repeat == Repeat::All {
                Some(0)
            } else {
                None
            }
        } else if cur > 0 {
            Some(cur - 1)
        } else if g.state.repeat == Repeat::All {
            Some(len - 1)
        } else {
            Some(0)
        };
        match next {
            Some(i) => {
                let play = g.state.playback == Playback::Playing;
                self.set_index(g, i, 0, play);
            }
            None => {
                g.state.playback = Playback::Stopped;
                Self::anchor(&mut g.state, 0);
                self.emit_state(g, &["playback", "position"]);
            }
        }
    }

    fn run(&self, cmd: PlayerCommand) -> Result<Value, ErrorBody> {
        use PlayerCommand as P;
        let mut guard = self.inner.lock().unwrap();
        let g = &mut *guard;
        match cmd {
            P::Play => {
                if g.queue.is_empty() {
                    return Err(ErrorBody::new(ErrorCode::Unavailable, "queue is empty"));
                }
                let pos = if g.current.is_some() {
                    Self::now_pos(&g.state)
                } else {
                    0
                };
                let idx = g.current.unwrap_or(0);
                self.set_index(g, idx, pos, true);
            }
            P::Pause => {
                if g.state.playback == Playback::Playing {
                    let pos = Self::now_pos(&g.state);
                    g.state.playback = Playback::Paused;
                    Self::anchor(&mut g.state, pos);
                    self.emit_state(g, &["playback", "position"]);
                }
            }
            P::Toggle => {
                drop(guard);
                let playing = self.inner.lock().unwrap().state.playback == Playback::Playing;
                return self.run(if playing { P::Pause } else { P::Play });
            }
            P::Stop => {
                g.state.playback = Playback::Stopped;
                Self::anchor(&mut g.state, 0);
                self.emit_state(g, &["playback", "position"]);
            }
            P::Next => self.step(g, true),
            P::Previous => {
                if Self::now_pos(&g.state) > 3_000 {
                    Self::anchor(&mut g.state, 0);
                    self.emit_state(g, &["position"]);
                } else {
                    self.step(g, false);
                }
            }
            P::Seek {
                position_ms,
                delta_ms,
            } => {
                let cur = Self::now_pos(&g.state) as i64;
                let target = position_ms
                    .map(|p| p as i64)
                    .unwrap_or(cur + delta_ms.unwrap_or(0))
                    .max(0) as u64;
                let dur = g
                    .state
                    .current
                    .as_ref()
                    .and_then(|c| c.item.meta.duration_ms)
                    .unwrap_or(u64::MAX);
                Self::anchor(&mut g.state, target.min(dur));
                self.emit_state(g, &["position"]);
            }
            P::Jump { uid } => {
                let i = g
                    .queue
                    .index_of(&uid)
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such uid"))?;
                self.set_index(g, i, 0, true);
            }
            P::Start { index, position_ms } => {
                if index >= g.queue.len() {
                    return Err(ErrorBody::bad_request("index out of range"));
                }
                self.set_index(g, index, position_ms, true);
            }
            P::SetVolume { volume, delta } => {
                g.state.volume = volume
                    .unwrap_or(g.state.volume + delta.unwrap_or(0.0))
                    .clamp(0.0, 1.0);
                self.emit_state(g, &["volume"]);
            }
            P::SetMuted(m) => {
                g.state.muted = m;
                self.emit_state(g, &["muted"]);
            }
            P::SetShuffle(s) => {
                g.state.shuffle = s;
                self.emit_state(g, &["shuffle"]);
            }
            P::SetRepeat(r) => {
                g.state.repeat = r;
                self.emit_state(g, &["repeat"]);
            }
            P::SetSpeed(s) => {
                let pos = Self::now_pos(&g.state);
                g.state.speed = s;
                Self::anchor(&mut g.state, pos);
                self.emit_state(g, &["speed", "position"]);
            }
            P::QueueInsert {
                at,
                items,
                if_version,
            } => {
                Self::check_version(g, if_version)?;
                let base = g.queue.version();
                let at = g.queue.resolve_at(at, g.current);
                let op = g.queue.insert(at, self.mark(items));
                if let Some(c) = g.current
                    && at <= c
                {
                    g.current = Some(
                        c + match &op {
                            QueueOp::Insert { items, .. } => items.len(),
                            _ => 0,
                        },
                    );
                }
                let result = Self::inserted_result(&op);
                self.emit_queue(base, g.queue.version(), vec![op]);
                Self::sync_current(g);
                self.emit_state(g, &["queue", "current"]);
                return Ok(result);
            }
            P::QueueRemove { uids, if_version } => {
                Self::check_version(g, if_version)?;
                let base = g.queue.version();
                let current_uid = g.state.current.as_ref().map(|c| c.item.uid.clone());
                if let Some(op) = g.queue.remove(&uids) {
                    g.current = match current_uid {
                        Some(u) => g.queue.index_of(&u).or_else(|| {
                            (!g.queue.is_empty())
                                .then(|| g.current.unwrap_or(0).min(g.queue.len() - 1))
                        }),
                        None => None,
                    };
                    self.emit_queue(base, g.queue.version(), vec![op]);
                    Self::sync_current(g);
                    self.emit_state(g, &["queue", "current"]);
                }
            }
            P::QueueMove {
                uid,
                to,
                if_version,
            } => {
                Self::check_version(g, if_version)?;
                let base = g.queue.version();
                let current_uid = g.state.current.as_ref().map(|c| c.item.uid.clone());
                let op = g
                    .queue
                    .move_item(&uid, to)
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such uid"))?;
                g.current = current_uid.and_then(|u| g.queue.index_of(&u));
                self.emit_queue(base, g.queue.version(), vec![op]);
                Self::sync_current(g);
                self.emit_state(g, &["queue", "current"]);
            }
            P::QueueClear { if_version } => {
                Self::check_version(g, if_version)?;
                let base = g.queue.version();
                let op = g.queue.clear();
                g.current = None;
                g.state.playback = Playback::Stopped;
                Self::anchor(&mut g.state, 0);
                self.emit_queue(base, g.queue.version(), vec![op]);
                Self::sync_current(g);
                self.emit_state(g, &["queue", "current", "playback", "position"]);
            }
            P::QueueReplace {
                items,
                start_index,
                position_ms,
                play,
            } => {
                let base = g.queue.version();
                let clear = g.queue.clear();
                let insert = g.queue.insert(0, self.mark(items));
                let result = Self::inserted_result(&insert);
                self.emit_queue(base, g.queue.version(), vec![clear, insert]);
                if g.queue.is_empty() {
                    g.current = None;
                    g.state.playback = Playback::Stopped;
                    Self::sync_current(g);
                    Self::anchor(&mut g.state, 0);
                    self.emit_state(g, &["queue", "current", "playback", "position"]);
                } else {
                    g.state.queue = g.queue.info();
                    self.set_index(g, start_index.min(g.queue.len() - 1), position_ms, play);
                }
                return Ok(result);
            }
        }
        Ok(json!({}))
    }
}

impl PlayerBackend for FakePlayer {
    fn capabilities(&self) -> Vec<String> {
        ["queue.edit", "volume", "seek", "speed"]
            .map(String::from)
            .to_vec()
    }

    fn state(&self) -> PlayerState {
        self.inner.lock().unwrap().state.clone()
    }

    fn queue_page(&self, offset: usize, limit: usize, byte_budget: usize) -> QueuePage {
        self.inner
            .lock()
            .unwrap()
            .queue
            .page(offset, limit, byte_budget)
    }

    fn subscribe(&self) -> broadcast::Receiver<BackendEvent> {
        self.events.subscribe()
    }

    async fn execute(&self, cmd: PlayerCommand) -> Result<Value, ErrorBody> {
        self.run(cmd)
    }
}
