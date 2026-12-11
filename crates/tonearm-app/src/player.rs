//! The player service: drives the playback engine from the play queue.
//!
//! * Its command set and state are the remote-control protocol's
//!   ([`PlayerCommand`], [`PlayerState`], PROTOCOL.md §8–§9), so local UIs and
//!   remote controllers use exactly the same API, and [`Player`] implements
//!   [`PlayerBackend`] directly.
//! * Queue policy lives here: what plays next (repeat, shuffle), gapless
//!   preparation of the next item, skipping items that cannot be resolved or
//!   fail to play, history thresholds, and saving the queue so it survives a
//!   restart.
//! * Engine events arrive on a dedicated thread; commands run on the caller's
//!   thread. Both take one short lock.

use crate::history::{self, Thresholds};
use crate::queue::{PlayQueue, Removed};
use crate::resolve::{Resolved, Resolver};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use tokio::sync::broadcast;
use tonearm_core::TrackId;
use tonearm_core::dsp::DspConfig;
use tonearm_core::dsp::config::ReplayGainConfig;
use tonearm_core::dsp::replaygain::{self, PlayContext};
use tonearm_core::settings::SkipSilence;
use tonearm_library::Database;
use tonearm_playback::output::Output;
use tonearm_playback::{
    EndReason, Engine, EngineConfig, Event, MediaOpener, PlayItem, PlayState, Transitions,
};
use tonearm_remote::backend::{BackendEvent, PlayerBackend};
use tonearm_remote::model::{
    Current, NewItem, Playback, PlayerState, PositionAnchor, QueueChanged, QueueItem, QueueOp,
    QueuePage, StateChanged,
};
use tonearm_remote::now_ms;
use tonearm_remote::request::PlayerCommand;
use tonearm_remote::wire::{ErrorBody, ErrorCode};

/// "Previous" restarts the current track when more than this much has played.
pub const REWIND_THRESHOLD_MS: u64 = 3_000;

#[derive(Debug, Clone)]
pub struct PlayerOptions {
    /// Prefix for queue item uids (unique per device).
    pub uid_prefix: String,
    pub engine: EngineConfig,
    pub thresholds: Thresholds,
    /// Consecutive failed items before playback stops instead of skipping on.
    pub max_consecutive_errors: u32,
    /// Saved queues kept (A03 §3).
    pub queues_retained: u32,
    /// Seed for shuffle (tests); `None` uses entropy.
    pub shuffle_seed: Option<u64>,
    pub skip_silence: SkipSilence,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        PlayerOptions {
            uid_prefix: "q".into(),
            engine: EngineConfig::default(),
            thresholds: Thresholds::default(),
            max_consecutive_errors: 5,
            queues_retained: tonearm_core::settings::QUEUES_RETAINED.default_value(),
            skip_silence: SkipSilence::Off,
            shuffle_seed: None,
        }
    }
}

#[derive(Debug, Clone)]
struct KeyInfo {
    uid: String,
    track: Option<TrackId>,
    duration_ms: Option<u64>,
    start_ms: u64,
}

/// Commands that change what plays (logged); `None` for the rest
/// (seeks, volume, queue edits), which can come in bursts.
fn transport_name(cmd: &PlayerCommand) -> Option<&'static str> {
    Some(match cmd {
        PlayerCommand::Play => "play",
        PlayerCommand::Pause => "pause",
        PlayerCommand::Toggle => "toggle",
        PlayerCommand::Stop => "stop",
        PlayerCommand::Next => "next",
        PlayerCommand::Previous => "previous",
        PlayerCommand::Start { .. } => "start",
        PlayerCommand::Jump { .. } => "jump",
        PlayerCommand::QueueReplace { .. } => "queue-replace",
        _ => return None,
    })
}

struct Inner {
    /// When the last load was sent (for the time-to-first-audio log).
    loaded_at: Option<std::time::Instant>,
    engine: Option<Engine>,
    queue: PlayQueue,
    state: PlayerState,
    db: Arc<Database>,
    resolver: Arc<dyn Resolver>,
    rng: StdRng,
    opts: PlayerOptions,
    events: broadcast::Sender<BackendEvent>,
    next_key: u64,
    keys: HashMap<u64, KeyInfo>,
    /// Engine key of the current item, while the engine holds it.
    loaded: Option<u64>,
    /// Key of the last item this player loaded itself (a skip, a jump, a
    /// restore). Keys only grow, so an engine start with a smaller key was
    /// sent before that load and is stale, however late it is handled.
    load_key: u64,
    /// Engine key and uid of the prepared next item.
    prepared: Option<(u64, String)>,
    /// Start position for the current item when the engine does not hold it.
    resume_ms: u64,
    stored_id: Option<i64>,
    errors_in_row: u32,
    /// ReplayGain settings of the active output profile (A16.2).
    rg: ReplayGainConfig,
    skip_silence: SkipSilence,
}

/// See module docs.
pub struct Player {
    inner: Arc<Mutex<Inner>>,
    events: broadcast::Sender<BackendEvent>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Handles app-level requests from paired devices (`sources.share`).
    extensions: Mutex<Option<ExtensionHandler>>,
}

/// An app-level request handler: (request type, body, sender's name) →
/// response body or error text. Runs on a blocking thread.
pub type ExtensionHandler =
    Arc<dyn Fn(&str, serde_json::Value, &str) -> Result<serde_json::Value, String> + Send + Sync>;

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player").finish_non_exhaustive()
    }
}

fn unavailable(msg: &str) -> ErrorBody {
    ErrorBody::new(ErrorCode::Unavailable, msg)
}

impl Player {
    /// Starts the engine on `output` and restores the active saved queue.
    pub fn start(
        output: Box<dyn Output>,
        db: Arc<Database>,
        resolver: Arc<dyn Resolver>,
        opener: Arc<dyn MediaOpener>,
        opts: PlayerOptions,
    ) -> Result<Arc<Player>, tonearm_playback::EngineError> {
        let rg = opts.engine.dsp.replaygain.clone();
        let skip_silence = opts.skip_silence;
        let (engine, engine_events) = Engine::start(output, opener, opts.engine.clone())?;
        let (events, _) = broadcast::channel(512);
        let rng = match opts.shuffle_seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_entropy(),
        };
        let state = PlayerState {
            speed: f64::from(opts.engine.speed.clamp(0.5, 3.0)),
            ..PlayerState::default()
        };
        let mut inner = Inner {
            loaded_at: None,
            engine: Some(engine),
            queue: PlayQueue::new(opts.uid_prefix.clone()),
            state,
            db,
            resolver,
            rng,
            opts,
            events: events.clone(),
            next_key: 0,
            keys: HashMap::new(),
            loaded: None,
            load_key: 0,
            prepared: None,
            resume_ms: 0,
            stored_id: None,
            errors_in_row: 0,
            rg,
            skip_silence,
        };
        inner.restore();
        let inner = Arc::new(Mutex::new(inner));
        let worker = inner.clone();
        let thread = std::thread::Builder::new()
            .name("tonearm-player".into())
            .spawn(move || {
                for ev in engine_events {
                    let mut g = worker.lock().unwrap_or_else(|p| p.into_inner());
                    let before = g.state.playback;
                    let what = match &ev {
                        Event::State(s) => Some(format!("engine {s:?}")),
                        Event::TrackEnded { reason, .. } => Some(format!("ended {reason:?}")),
                        Event::TrackStarted { .. } => Some("started".into()),
                        Event::Error { .. } => Some("error".into()),
                        _ => None,
                    };
                    g.on_engine(ev);
                    let flap = matches!(
                        (before, g.state.playback),
                        (Playback::Playing, Playback::Buffering)
                            | (Playback::Buffering, Playback::Playing)
                    );
                    if g.state.playback != before
                        && let Some(what) = what
                    {
                        // Underruns flap between these two: debug only.
                        if flap {
                            tracing::debug!(
                                target: "tonearm::transport",
                                from = ?before,
                                to = ?g.state.playback,
                                cause = %what,
                                "playback changed"
                            );
                            continue;
                        }
                        tracing::info!(
                            target: "tonearm::transport",
                            from = ?before,
                            to = ?g.state.playback,
                            cause = %what,
                            "playback changed"
                        );
                    }
                }
            })
            .map_err(tonearm_playback::EngineError::Thread)?;
        Ok(Arc::new(Player {
            inner,
            events,
            thread: Mutex::new(Some(thread)),
            extensions: Mutex::new(None),
        }))
    }

    /// Installs the handler for app-level requests from paired devices.
    pub fn set_extension_handler(&self, h: ExtensionHandler) {
        *self.extensions.lock().unwrap() = Some(h);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs a command (local UI, MPRIS or a remote session).
    pub fn command(&self, cmd: PlayerCommand) -> Result<Value, ErrorBody> {
        let mut g = self.lock();
        let Some(name) = transport_name(&cmd) else {
            return g.execute(cmd);
        };
        let before = g.state.playback;
        let r = g.execute(cmd);
        // Transport commands come at human rate: always logged, with the
        // outcome, so a "play snapped back" report shows who paused.
        tracing::info!(
            target: "tonearm::transport",
            command = name,
            from = ?before,
            to = ?g.state.playback,
            error = r.as_ref().err().map(|e| e.message.as_str()),
            "command"
        );
        r
    }

    /// Current state, with a fresh position anchor.
    pub fn snapshot(&self) -> PlayerState {
        let mut g = self.lock();
        let pos = g.position_ms();
        g.state.position = g.make_anchor(pos);
        g.state.clone()
    }

    /// Current position in ms.
    pub fn position_ms(&self) -> u64 {
        self.lock().position_ms()
    }

    /// Queue items in play order.
    pub fn queue_items(&self) -> Vec<QueueItem> {
        self.lock().queue.play_items().cloned().collect()
    }

    pub fn set_transitions(&self, t: Transitions) {
        if let Some(e) = &self.lock().engine {
            e.set_transitions(t);
        }
    }

    /// Applies a processing profile; its ReplayGain settings take effect
    /// from the next prepared item (the current one keeps its gain).
    pub fn set_dsp(&self, cfg: &DspConfig, bypass: bool) {
        let mut g = self.lock();
        g.rg = if bypass {
            ReplayGainConfig::default()
        } else {
            cfg.replaygain.clone()
        };
        if let Some(e) = &g.engine {
            e.set_dsp(cfg, bypass);
        }
        g.refresh_next();
    }

    pub fn set_tempo(&self, speed: f32, pitch_semitones: f32) {
        let mut g = self.lock();
        if let Some(e) = &g.engine {
            e.set_tempo(speed, pitch_semitones);
        }
        // The anchor advances at the playback speed (MPRIS Rate, remote
        // position): re-anchor at the current position with the new rate.
        let speed = f64::from(speed.clamp(0.5, 3.0));
        if g.state.speed != speed {
            g.state.speed = speed;
            let ms = g.position_ms();
            g.anchor(ms);
            g.emit_state(&["speed", "position"]);
        }
    }

    pub fn set_skip_silence(&self, mode: SkipSilence) {
        let mut g = self.lock();
        g.skip_silence = mode;
        // Re-evaluated for the current item on its next load; apply the plain modes now.
        if let Some(e) = &g.engine {
            match mode {
                SkipSilence::Off => e.set_skip_silence(false),
                SkipSilence::On => e.set_skip_silence(true),
                SkipSilence::AudiobooksOnly => {}
            }
        }
    }

    /// Engine underrun/frame counters.
    pub fn stats(&self) -> Option<tonearm_playback::Stats> {
        self.lock().engine.as_ref().map(|e| e.stats())
    }

    /// Saves the queue position and stops the engine. Idempotent.
    pub fn shutdown(&self) {
        let engine = {
            let mut g = self.lock();
            g.persist_state();
            g.engine.take()
        };
        if let Some(e) = engine {
            e.shutdown();
        }
        if let Some(t) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = t.join();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl PlayerBackend for Player {
    fn capabilities(&self) -> Vec<String> {
        let mut caps: Vec<String> = ["queue.edit", "volume", "seek"].map(String::from).to_vec();
        if self.extensions.lock().unwrap().is_some() {
            caps.push("sources.share".into());
        }
        caps
    }

    fn extension(
        &self,
        caller: &tonearm_remote::backend::Caller,
        t: &str,
        body: serde_json::Value,
    ) -> impl std::future::Future<Output = Result<serde_json::Value, ErrorBody>> + Send {
        let handler = self.extensions.lock().unwrap().clone();
        let (t, from) = (t.to_owned(), caller.peer.name.clone());
        async move {
            let Some(h) = handler else {
                return Err(ErrorBody::unsupported(&t));
            };
            tokio::task::spawn_blocking(move || h(&t, body, &from))
                .await
                .map_err(|e| ErrorBody::new(ErrorCode::Internal, e.to_string()))?
                .map_err(|e| ErrorBody::new(ErrorCode::BadRequest, &e))
        }
    }

    fn state(&self) -> PlayerState {
        self.lock().state.clone()
    }

    fn queue_page(&self, offset: usize, limit: usize, byte_budget: usize) -> QueuePage {
        let g = self.lock();
        let mut items = Vec::new();
        let mut size = 0usize;
        for item in g.queue.play_items().skip(offset).take(limit) {
            let len = serde_json::to_vec(item).map_or(usize::MAX, |v| v.len()) + 1;
            if !items.is_empty() && size + len > byte_budget {
                break;
            }
            size += len;
            items.push(item.clone());
        }
        QueuePage {
            version: g.queue.version(),
            offset,
            items,
            total: g.queue.len(),
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<BackendEvent> {
        self.events.subscribe()
    }

    async fn execute(&self, cmd: PlayerCommand) -> Result<Value, ErrorBody> {
        self.command(cmd)
    }
}

impl Inner {
    // ---- state and events -------------------------------------------------

    fn position_ms(&self) -> u64 {
        if let (Some(key), Some(e)) = (self.loaded, &self.engine)
            && let Some((k, ms)) = e.position()
            && k == key
        {
            return ms;
        }
        if self.loaded.is_some() {
            let dur = self
                .state
                .current
                .as_ref()
                .and_then(|c| c.item.meta.duration_ms);
            return self.state.position.position_at(now_ms(), dur);
        }
        self.resume_ms
    }

    fn make_anchor(&self, ms: u64) -> PositionAnchor {
        PositionAnchor {
            ms,
            at_ms: now_ms(),
            rate: if self.state.playback == Playback::Playing {
                self.state.speed
            } else {
                0.0
            },
        }
    }

    fn anchor(&mut self, ms: u64) {
        self.state.position = self.make_anchor(ms);
    }

    fn sync_current(&mut self) {
        self.state.current = self.queue.current().and_then(|k| {
            self.queue.at(k).map(|item| Current {
                index: k,
                item: item.clone(),
            })
        });
        self.state.queue = tonearm_remote::model::QueueInfo {
            version: self.queue.version(),
            length: self.queue.len(),
        };
        self.state.shuffle = self.queue.shuffled();
        self.state.repeat = self.queue.repeat();
    }

    fn emit_state(&mut self, fields: &[&str]) {
        let base = self.state.version;
        self.state.version += 1;
        let Ok(Value::Object(full)) = serde_json::to_value(&self.state) else {
            return;
        };
        let set = fields
            .iter()
            .filter_map(|f| full.get(*f).map(|v| ((*f).to_owned(), v.clone())))
            .collect();
        let _ = self.events.send(BackendEvent::State(StateChanged {
            version: self.state.version,
            base,
            set,
        }));
    }

    /// Announces queue ops made since `base` and the state fields that follow from them.
    fn emit_queue(&mut self, base: u64, ops: Vec<QueueOp>) {
        if ops.is_empty() {
            return;
        }
        let version = self.queue.version();
        let _ = self
            .events
            .send(BackendEvent::Queue(QueueChanged { version, base, ops }));
        self.sync_current();
        self.emit_state(&["queue", "current", "shuffle"]);
    }

    fn set_playback(&mut self, p: Playback, pos: u64) {
        self.state.playback = p;
        self.anchor(pos);
        self.emit_state(&["playback", "position"]);
    }

    // ---- persistence ------------------------------------------------------

    fn restore(&mut self) {
        match self.db.active_queue() {
            Ok(Some(stored)) => {
                let (q, pos) = PlayQueue::from_stored(&self.opts.uid_prefix, &stored);
                self.queue = q;
                self.stored_id = stored.id;
                self.resume_ms = pos;
                self.sync_current();
                self.anchor(pos);
                tracing::info!(items = self.queue.len(), "restored play queue");
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "cannot restore play queue"),
        }
    }

    fn persist_full(&mut self, new_queue: bool) {
        let pos = self.position_ms();
        let id = if new_queue { None } else { self.stored_id };
        match self.db.save_queue(&self.queue.to_stored(id, pos), now_ms()) {
            Ok(id) => {
                self.stored_id = Some(id);
                if new_queue && let Err(e) = self.db.prune_queues(self.opts.queues_retained) {
                    tracing::warn!(error = %e, "cannot prune saved queues");
                }
            }
            Err(e) => tracing::warn!(error = %e, "cannot save play queue"),
        }
    }

    fn persist_state(&mut self) {
        let Some(id) = self.stored_id else { return };
        let st =
            serde_json::to_value(self.queue.saved_state(self.position_ms())).unwrap_or_default();
        if let Err(e) = self.db.save_queue_state(id, &st, now_ms()) {
            tracing::warn!(error = %e, "cannot save queue state");
        }
    }

    // ---- engine control ---------------------------------------------------

    fn key_for(&mut self, uid: &str, r: &Resolved, duration_ms: Option<u64>, start_ms: u64) -> u64 {
        self.next_key += 1;
        let key = self.next_key;
        self.keys.insert(
            key,
            KeyInfo {
                uid: uid.to_owned(),
                track: r.track,
                duration_ms,
                start_ms,
            },
        );
        key
    }

    /// Whether play position `k` is part of an album played in order: not
    /// shuffled, and a neighbour in play order is from the same album.
    fn album_in_order(&self, k: usize) -> bool {
        if self.queue.shuffled() {
            return false;
        }
        let Some(album) = self.queue.at(k).and_then(|i| i.meta.album.clone()) else {
            return false;
        };
        let same = |j: Option<usize>| {
            j.and_then(|j| self.queue.at(j))
                .is_some_and(|i| i.meta.album.as_deref() == Some(album.as_str()))
        };
        same(k.checked_sub(1)) || same(Some(k + 1))
    }

    fn play_item(&self, key: u64, r: &Resolved, k: usize) -> PlayItem {
        let album = self.album_in_order(k);
        let ctx = if album {
            PlayContext::Album
        } else {
            PlayContext::Other
        };
        let gain = replaygain::resolve(&self.rg, &r.gain, ctx);
        PlayItem {
            key,
            locator: r.locator.clone(),
            extension: r.extension.clone(),
            // No crossfade between album tracks played in order (A03 §6).
            allow_crossfade: !album,
            gain_mb: (gain.gain_db * 100.0).round() as i32,
        }
    }

    /// Skip silence follows the setting and, for "audiobooks only", the item.
    fn apply_skip_silence(&self, r: &Resolved) {
        let on = match self.skip_silence {
            SkipSilence::Off => false,
            SkipSilence::On => true,
            SkipSilence::AudiobooksOnly => r.audiobook,
        };
        if let Some(e) = &self.engine {
            e.set_skip_silence(on);
        }
    }

    /// First resolvable play position at or after `from` (wrapping only with repeat),
    /// at most one pass over the queue.
    fn resolvable_from(&self, from: usize) -> Option<(usize, Resolved)> {
        let len = self.queue.len();
        let mut k = from;
        for _ in 0..len {
            let item = self.queue.at(k)?;
            if !item.meta.unavailable
                && let Some(r) = self.resolver.resolve_item(&item.media, &item.meta)
            {
                return Some((k, r));
            }
            k = self.queue.next_after(k, false)?;
        }
        None
    }

    /// Loads play position `k` (or the next playable one) into the engine.
    fn load_index(&mut self, k: usize, start_ms: u64, play: bool) -> Result<(), ErrorBody> {
        let Some((k, r)) = self.resolvable_from(k) else {
            self.stop_engine();
            self.set_playback(Playback::Stopped, 0);
            return Err(unavailable("no playable item in the queue"));
        };
        self.queue.set_current(k);
        let item = self.queue.at(k).expect("resolved").clone();
        let key = self.key_for(&item.uid, &r, item.meta.duration_ms, start_ms);
        self.apply_skip_silence(&r);
        let item = self.play_item(key, &r, k);
        tracing::debug!(index = k, key, start_ms, play, "load");
        if let Some(e) = &self.engine {
            e.load(item, start_ms, play);
        }
        self.loaded_at = Some(std::time::Instant::now());
        self.loaded = Some(key);
        self.load_key = key;
        self.prepared = None;
        self.resume_ms = start_ms;
        self.state.playback = if play {
            Playback::Playing
        } else {
            Playback::Paused
        };
        self.sync_current();
        self.anchor(start_ms);
        self.emit_state(&["playback", "position", "current"]);
        self.persist_state();
        Ok(())
    }

    fn stop_engine(&mut self) {
        if let Some(e) = &self.engine {
            e.stop();
        }
        self.loaded = None;
        self.prepared = None;
    }

    /// Prepares the item that follows `after` (a play position) for a gapless start.
    fn prepare_after(&mut self, after: usize) {
        let target = self.queue.next_after(after, true).and_then(|k| {
            // Repeat-one replays the same item; otherwise skip unplayable ones.
            if k == after {
                let item = self.queue.at(k)?;
                self.resolver
                    .resolve_item(&item.media, &item.meta)
                    .map(|r| (k, r))
            } else {
                self.resolvable_from(k)
            }
        });
        match target {
            Some((k, r)) => {
                let item = self.queue.at(k).expect("resolved").clone();
                if self
                    .prepared
                    .as_ref()
                    .is_some_and(|(_, uid)| *uid == item.uid)
                    && k != after
                {
                    return;
                }
                let key = self.key_for(&item.uid, &r, item.meta.duration_ms, 0);
                let next = self.play_item(key, &r, k);
                if let Some(e) = &self.engine {
                    e.set_next(Some(next));
                }
                self.prepared = Some((key, item.uid));
            }
            None => {
                if self.prepared.take().is_some()
                    && let Some(e) = &self.engine
                {
                    e.set_next(None);
                }
            }
        }
    }

    /// Re-prepares the next item after a queue or mode change.
    fn refresh_next(&mut self) {
        if self.loaded.is_some()
            && let Some(cur) = self.queue.current()
        {
            self.prepared = None;
            self.prepare_after(cur);
        }
    }

    fn on_engine(&mut self, ev: Event) {
        match ev {
            Event::TrackStarted { key } => {
                // The engine reported it before a skip that this player has
                // handled since: moving back to it would make the next skip
                // start from the wrong item.
                if key < self.load_key {
                    tracing::debug!(key, load_key = self.load_key, "stale track start ignored");
                    return;
                }
                let Some(info) = self.keys.get(&key).cloned() else {
                    return;
                };
                if self.loaded == Some(key)
                    && let Some(t) = self.loaded_at.take()
                {
                    tracing::info!(
                        target: "tonearm::transport",
                        start_ms = info.start_ms,
                        first_audio_ms = t.elapsed().as_millis() as u64,
                        "track started"
                    );
                }
                if let Some(k) = self.queue.index_of(&info.uid) {
                    self.queue.set_current(k);
                }
                self.loaded = Some(key);
                if self.prepared.as_ref().is_some_and(|(p, _)| *p == key) {
                    self.prepared = None;
                }
                self.errors_in_row = 0;
                if self.state.playback != Playback::Paused {
                    self.state.playback = Playback::Playing;
                }
                self.sync_current();
                self.anchor(info.start_ms);
                self.emit_state(&["playback", "position", "current"]);
                self.persist_state();
            }
            Event::NeedNext { after } => {
                if Some(after) == self.loaded
                    && let Some(cur) = self.queue.current()
                {
                    self.prepare_after(cur);
                }
            }
            Event::Duration { key, duration_ms } => {
                if let Some(i) = self.keys.get_mut(&key)
                    && i.duration_ms.is_none()
                {
                    i.duration_ms = duration_ms;
                }
            }
            Event::TrackEnded {
                key,
                listened_ms,
                reason,
            } => self.on_ended(key, listened_ms, reason),
            Event::Error { key, message } => {
                tracing::warn!(key, %message, "item failed to play");
            }
            Event::State(s) => match s {
                PlayState::Buffering if self.state.playback == Playback::Playing => {
                    let pos = self.position_ms();
                    self.set_playback(Playback::Buffering, pos);
                }
                PlayState::Playing if self.state.playback == Playback::Buffering => {
                    let pos = self.position_ms();
                    self.set_playback(Playback::Playing, pos);
                }
                // The engine went idle. It is real only if the item we loaded has
                // ended; otherwise a newer load (skip, error recovery) supersedes it.
                PlayState::Stopped if self.loaded.is_none_or(|k| !self.keys.contains_key(&k)) => {
                    self.loaded = None;
                    // The next item arrived too late for a gapless start (a very
                    // short track): start it now.
                    if let Some((_, uid)) = self.prepared.take()
                        && let Some(k) = self.queue.index_of(&uid)
                    {
                        let _ = self.load_index(k, 0, true);
                    } else if self.state.playback != Playback::Stopped {
                        self.resume_ms = 0;
                        self.set_playback(Playback::Stopped, 0);
                        self.persist_state();
                    }
                }
                _ => {}
            },
        }
    }

    fn on_ended(&mut self, key: u64, listened_ms: u64, reason: EndReason) {
        let Some(info) = self.keys.remove(&key) else {
            return;
        };
        if let Some(track) = info.track
            && let Some(outcome) =
                history::outcome(self.opts.thresholds, listened_ms, info.duration_ms, reason)
            && let Err(e) = self.db.record_play(track, outcome, now_ms(), listened_ms)
        {
            tracing::warn!(error = %e, "cannot record play");
        }
        if Some(key) != self.loaded {
            return;
        }
        match reason {
            // The engine continues into the prepared item by itself.
            _ if self.prepared.is_some() && reason != EndReason::Stopped => {}
            EndReason::Error => {
                self.errors_in_row += 1;
                let next = self
                    .queue
                    .current()
                    .and_then(|c| self.queue.next_after(c, false));
                match next {
                    Some(k) if self.errors_in_row < self.opts.max_consecutive_errors => {
                        let play = self.state.playback != Playback::Paused;
                        let _ = self.load_index(k, 0, play);
                    }
                    _ => {
                        tracing::warn!(errors = self.errors_in_row, "stopping after failed items");
                        self.loaded = None;
                    }
                }
            }
            _ => self.loaded = None,
        }
    }

    // ---- commands ---------------------------------------------------------

    fn check_version(&self, if_version: Option<u64>) -> Result<(), ErrorBody> {
        match if_version {
            Some(v) if v != self.queue.version() => Err(ErrorBody::conflict(self.queue.version())),
            _ => Ok(()),
        }
    }

    fn mark_unresolved(&self, items: Vec<NewItem>) -> Vec<NewItem> {
        items
            .into_iter()
            .map(|mut i| {
                i.meta.unavailable = self.resolver.resolve_item(&i.media, &i.meta).is_none();
                i
            })
            .collect()
    }

    fn playing(&self) -> bool {
        matches!(self.state.playback, Playback::Playing | Playback::Buffering)
    }

    fn execute(&mut self, cmd: PlayerCommand) -> Result<Value, ErrorBody> {
        use PlayerCommand as P;
        match cmd {
            P::Play => {
                if self.loaded.is_some() {
                    if !self.playing() {
                        let pos = self.position_ms();
                        if let Some(e) = &self.engine {
                            e.play();
                        }
                        self.set_playback(Playback::Playing, pos);
                    }
                } else if self.queue.is_empty() {
                    return Err(unavailable("queue is empty"));
                } else {
                    let k = self.queue.current().unwrap_or(0);
                    let pos = self.resume_ms;
                    self.load_index(k, pos, true)?;
                }
            }
            P::Pause => {
                if self.loaded.is_some() && self.playing() {
                    let pos = self.position_ms();
                    if let Some(e) = &self.engine {
                        e.pause();
                    }
                    self.resume_ms = pos;
                    self.set_playback(Playback::Paused, pos);
                    self.persist_state();
                }
            }
            P::Toggle => {
                return self.execute(if self.playing() { P::Pause } else { P::Play });
            }
            P::Stop => {
                self.stop_engine();
                self.resume_ms = 0;
                self.set_playback(Playback::Stopped, 0);
                self.persist_state();
            }
            P::Next => match self.queue.next_index(false) {
                Some(k) => {
                    let play = self.playing() || self.loaded.is_none();
                    self.load_index(k, 0, play)?;
                }
                None => return self.execute(P::Stop),
            },
            P::Previous => {
                if self.position_ms() > REWIND_THRESHOLD_MS {
                    return self.execute(P::Seek {
                        position_ms: Some(0),
                        delta_ms: None,
                    });
                }
                if let Some(k) = self.queue.previous_index() {
                    let play = self.playing() || self.loaded.is_none();
                    self.load_index(k, 0, play)?;
                }
            }
            P::Seek {
                position_ms,
                delta_ms,
            } => {
                if self.state.current.is_none() {
                    return Err(unavailable("nothing to seek"));
                }
                let cur = self.position_ms() as i64;
                let mut target = position_ms
                    .map(|p| p as i64)
                    .unwrap_or(cur + delta_ms.unwrap_or(0))
                    .max(0) as u64;
                if let Some(d) = self
                    .state
                    .current
                    .as_ref()
                    .and_then(|c| c.item.meta.duration_ms)
                {
                    target = target.min(d);
                }
                match (self.loaded, &self.engine) {
                    (Some(key), Some(e)) => {
                        e.seek(target);
                        if let Some(i) = self.keys.get_mut(&key) {
                            i.start_ms = target;
                        }
                        // The engine keeps the prepared next item across a seek.
                    }
                    _ => self.resume_ms = target,
                }
                self.anchor(target);
                self.emit_state(&["position"]);
            }
            P::Jump { uid } => {
                let k = self
                    .queue
                    .index_of(&uid)
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such queue item"))?;
                self.load_index(k, 0, true)?;
            }
            P::Start { index, position_ms } => {
                if index >= self.queue.len() {
                    return Err(ErrorBody::new(ErrorCode::BadRequest, "index out of range"));
                }
                self.load_index(index, position_ms, true)?;
            }
            P::SetVolume { volume, delta } => {
                let v = volume
                    .unwrap_or(self.state.volume + delta.unwrap_or(0.0))
                    .clamp(0.0, 1.0);
                self.state.volume = v;
                self.apply_volume();
                self.emit_state(&["volume"]);
            }
            P::SetMuted(m) => {
                self.state.muted = m;
                self.apply_volume();
                self.emit_state(&["muted"]);
            }
            P::SetShuffle(on) => {
                let base = self.queue.version();
                let ops = self.queue.set_shuffle(on, &mut self.rng);
                self.emit_queue(base, ops);
                self.refresh_next();
                self.persist_full(false);
            }
            P::SetRepeat(r) => {
                self.queue.set_repeat(r);
                self.sync_current();
                self.emit_state(&["repeat"]);
                self.refresh_next();
                self.persist_state();
            }
            P::SetSpeed(_) => return Err(ErrorBody::unsupported("player.set_speed")),
            P::QueueInsert {
                at,
                items,
                if_version,
            } => {
                self.check_version(if_version)?;
                let base = self.queue.version();
                let items = self.mark_unresolved(items);
                let (minted, ops) = self.queue.insert(at, items);
                self.emit_queue(base, ops);
                self.refresh_next();
                self.persist_full(false);
                return Ok(json!({
                    "uids": minted.iter().map(|i| &i.uid).collect::<Vec<_>>(),
                    "unresolved": minted.iter().filter(|i| i.meta.unavailable).map(|i| &i.uid).collect::<Vec<_>>(),
                }));
            }
            P::QueueRemove { uids, if_version } => {
                self.check_version(if_version)?;
                let base = self.queue.version();
                let was_playing = self.playing();
                let (ops, removed) = self.queue.remove(&uids);
                self.emit_queue(base, ops);
                match removed {
                    Removed::CurrentReplaced if self.loaded.is_some() => {
                        let k = self.queue.current().unwrap_or(0);
                        let _ = self.load_index(k, 0, was_playing);
                    }
                    Removed::CurrentEnded if self.loaded.is_some() => {
                        self.stop_engine();
                        self.set_playback(Playback::Stopped, 0);
                    }
                    Removed::CurrentReplaced | Removed::CurrentEnded => self.resume_ms = 0,
                    _ => self.refresh_next(),
                }
                if self.queue.is_empty() {
                    self.stop_engine();
                }
                self.persist_full(false);
            }
            P::QueueMove {
                uid,
                to,
                if_version,
            } => {
                self.check_version(if_version)?;
                let base = self.queue.version();
                let ops = self.queue.move_item(&uid, to);
                self.emit_queue(base, ops);
                self.refresh_next();
                self.persist_full(false);
            }
            P::QueueClear { if_version } => {
                self.check_version(if_version)?;
                self.stop_engine();
                let base = self.queue.version();
                let ops = self.queue.clear();
                self.resume_ms = 0;
                self.state.playback = Playback::Stopped;
                self.anchor(0);
                self.emit_queue(base, ops);
                self.emit_state(&["playback", "position"]);
                self.persist_full(false);
            }
            P::QueueReplace {
                items,
                start_index,
                position_ms,
                play,
            } => {
                if items.is_empty() || start_index >= items.len() {
                    return Err(ErrorBody::new(
                        ErrorCode::BadRequest,
                        "start_index out of range",
                    ));
                }
                let base = self.queue.version();
                let items = self.mark_unresolved(items);
                let shuffle = self.queue.shuffled();
                let ops = self
                    .queue
                    .replace(items, start_index, shuffle, &mut self.rng);
                self.stop_engine();
                self.emit_queue(base, ops);
                self.persist_full(true);
                let k = self.queue.current().unwrap_or(0);
                if play {
                    self.load_index(k, position_ms, true)?;
                } else {
                    self.resume_ms = position_ms;
                    self.set_playback(Playback::Stopped, position_ms);
                }
                let orig = self.queue.original_items();
                return Ok(json!({
                    "uids": orig.iter().map(|i| &i.uid).collect::<Vec<_>>(),
                    "unresolved": orig.iter().filter(|i| i.meta.unavailable).map(|i| &i.uid).collect::<Vec<_>>(),
                }));
            }
        }
        Ok(json!({}))
    }

    fn apply_volume(&self) {
        if let Some(e) = &self.engine {
            let v = if self.state.muted {
                0.0
            } else {
                self.state.volume
            };
            // Perceptual (cubic) curve: linear sliders feel even.
            e.set_volume((v * v * v) as f32);
        }
    }
}
