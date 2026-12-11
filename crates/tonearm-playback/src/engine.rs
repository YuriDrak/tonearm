//! Engine controller and public API.
//!
//! The controller thread owns playback logic (which slot is current, what is
//! next, generations for loads and seeks) and turns render/decoder
//! notifications into [`Event`]s for the app. Queue policy (what comes next,
//! repeat, shuffle) lives in the app: the engine asks for the next item with
//! [`Event::NeedNext`] and the app answers with [`Engine::set_next`].

use crate::curves::Transitions;
use crate::output::{Output, OutputError, OutputShared};
use crate::pool;
use crate::render::{
    EndReason, FrameTransitions, Published, Render, RenderCmd, RenderNote, TempoShared,
};
use crate::worker::{Worker, WorkerCmd, WorkerEvent};
use crate::{CHANNELS, MediaOpener};
use rtrb::RingBuffer;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;
use tonearm_dsp::DspConfig;
use tonearm_dsp::output_format::ResamplerQuality;

/// Something the engine can play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayItem {
    /// Opaque key chosen by the caller (e.g. a queue item uid hash); echoed in events.
    pub key: u64,
    /// Passed to the [`MediaOpener`] (a path for local files).
    pub locator: String,
    /// Format hint, e.g. `"flac"`.
    pub extension: Option<String>,
    /// Whether a crossfade into this item is allowed (false for albums played in order, A03 §6).
    pub allow_crossfade: bool,
    /// ReplayGain for this item in millibels (0 = none), resolved by the app
    /// (`tonearm_dsp::replaygain`). Applied to this voice only, before the mix.
    pub gain_mb: i32,
}

impl PlayItem {
    pub fn file(key: u64, path: &std::path::Path) -> Self {
        PlayItem {
            key,
            locator: path.to_string_lossy().into_owned(),
            extension: path.extension().and_then(|e| e.to_str()).map(str::to_owned),
            allow_crossfade: true,
            gain_mb: 0,
        }
    }

    /// Linear gain for `gain_mb` (exactly 1.0 when 0).
    pub fn gain(&self) -> f32 {
        if self.gain_mb == 0 {
            1.0
        } else {
            10f32.powf(self.gain_mb as f32 / 2000.0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Stopped,
    Playing,
    Paused,
    /// Playing, but waiting for data.
    Buffering,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    State(PlayState),
    /// An item's first audio is heard (after a load, or when a gapless/crossfade
    /// transition begins). Never sent for an item that fails before producing audio.
    TrackStarted {
        key: u64,
    },
    /// Length known after opening.
    Duration {
        key: u64,
        duration_ms: Option<u64>,
    },
    /// `listened_ms` counts audio actually rendered for this item (seeks excluded),
    /// for play/skip thresholds (A09 §F9.1).
    TrackEnded {
        key: u64,
        listened_ms: u64,
        reason: EndReason,
    },
    /// The engine has room for the item after `after`; answer with [`Engine::set_next`].
    NeedNext {
        after: u64,
    },
    Error {
        key: u64,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Decoded audio kept ahead per voice.
    pub prebuffer_ms: u32,
    /// Output ring between render and device.
    pub output_buffer_ms: u32,
    pub transitions: Transitions,
    /// Processing profile and global bypass (spec A16).
    pub dsp: DspConfig,
    pub dsp_bypass: bool,
    /// Speed (0.5–3.0) and pitch (semitones, ±12).
    pub speed: f32,
    pub pitch: f32,
    pub skip_silence: bool,
    pub resampler: ResamplerQuality,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            prebuffer_ms: 3_000,
            output_buffer_ms: 150,
            transitions: Transitions::default(),
            dsp: DspConfig::default(),
            dsp_bypass: false,
            speed: 1.0,
            pitch: 0.0,
            skip_silence: false,
            resampler: ResamplerQuality::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Output(#[from] OutputError),
    #[error("could not start engine thread: {0}")]
    Thread(#[from] std::io::Error),
}

enum Ctl {
    Load {
        item: PlayItem,
        start_ms: u64,
        play: bool,
    },
    SetNext(Option<PlayItem>),
    Play,
    Pause,
    Toggle,
    Stop,
    Seek(u64),
    Transitions(Transitions),
    Dsp(Box<DspConfig>, bool),
    Shutdown,
}

/// Engine statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub underruns: u64,
    pub frames_out: u64,
    /// Times the output reopened its device (e.g. headphones connected).
    pub output_reconnects: u64,
    /// Underruns the device reported itself (recovered by the backend).
    pub device_xruns: u64,
    /// Times the device was caught consuming faster than real time.
    pub clock_faults: u64,
    /// Frames handed to the device but not yet audible.
    pub latency_frames: u64,
}

/// A running playback engine.
pub struct Engine {
    ctl: Sender<Ctl>,
    rate: u32,
    output: Box<dyn Output>,
    output_shared: Arc<OutputShared>,
    published: Arc<Published>,
    tempo: Arc<TempoShared>,
    state: Arc<AtomicU8>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}

fn state_to_u8(s: PlayState) -> u8 {
    match s {
        PlayState::Stopped => 0,
        PlayState::Playing => 1,
        PlayState::Paused => 2,
        PlayState::Buffering => 3,
    }
}

fn u8_to_state(v: u8) -> PlayState {
    match v {
        1 => PlayState::Playing,
        2 => PlayState::Paused,
        3 => PlayState::Buffering,
        _ => PlayState::Stopped,
    }
}

fn frames_for(ms: u32, rate: u32) -> u64 {
    u64::from(ms) * u64::from(rate) / 1000
}

fn frame_transitions(t: &Transitions, rate: u32) -> FrameTransitions {
    FrameTransitions {
        crossfade: t.crossfade,
        fade_out: frames_for(t.fade_out_ms, rate),
        fade_in: frames_for(t.fade_in_ms, rate),
        out_curve: t.out_curve,
        in_curve: t.in_curve,
        transport: frames_for(t.transport_fade_ms, rate),
        smart: t.smart && t.crossfade,
    }
}

impl Engine {
    /// Starts the engine on `output`. Events arrive on the returned receiver.
    pub fn start(
        mut output: Box<dyn Output>,
        opener: Arc<dyn MediaOpener>,
        cfg: EngineConfig,
    ) -> Result<(Engine, Receiver<Event>), EngineError> {
        let rate = output.sample_rate();
        let chunks = (frames_for(cfg.prebuffer_ms, rate) as usize)
            .div_ceil(pool::CHUNK_FRAMES)
            .max(4);
        let (d0, r0) = pool::slot(chunks);
        let (d1, r1) = pool::slot(chunks);
        let out_samples = (frames_for(cfg.output_buffer_ms, rate) as usize)
            .max(crate::render::BLOCK * 2)
            * CHANNELS;
        let (out_tx, out_rx) = RingBuffer::<f32>::new(out_samples);
        let (cmd_tx, cmd_rx) = RingBuffer::<RenderCmd>::new(256);
        let (note_tx, note_rx) = RingBuffer::<RenderNote>::new(1024);
        let published = Arc::new(Published::default());
        for t in published
            .totals
            .iter()
            .chain(&published.leads)
            .chain(&published.tails)
        {
            t.store(u64::MAX, Ordering::Relaxed);
        }
        published.smart.store(
            cfg.transitions.smart && cfg.transitions.crossfade,
            Ordering::Relaxed,
        );
        let output_shared = Arc::new(OutputShared::default());
        let (dsp_ctl, dsp_chain) = tonearm_dsp::chain(rate, &cfg.dsp, cfg.dsp_bypass);
        let tempo = Arc::new(TempoShared::default());
        tempo
            .speed_bits
            .store(cfg.speed.to_bits(), Ordering::Relaxed);
        tempo
            .pitch_bits
            .store(cfg.pitch.to_bits(), Ordering::Relaxed);
        tempo
            .skip_silence
            .store(cfg.skip_silence, Ordering::Relaxed);

        let render = Render::new(
            [r0, r1],
            cmd_rx,
            note_tx,
            out_tx,
            published.clone(),
            output_shared.clone(),
            frame_transitions(&cfg.transitions, rate),
            dsp_chain,
            tempo.clone(),
            rate,
        );
        let mut threads = Vec::new();
        let render_thread = std::thread::Builder::new()
            .name("tonearm-render".into())
            .spawn(move || render.run())?;
        let render_handle = render_thread.thread().clone();
        threads.push(render_thread);

        let (ev_tx, ev_rx) = mpsc::channel();
        let (wev_tx, wev_rx) = mpsc::channel();
        let mut worker_tx = Vec::new();
        for (slot, io) in [d0, d1].into_iter().enumerate() {
            let (tx, rx) = mpsc::channel();
            worker_tx.push(tx);
            let w = Worker {
                slot,
                io,
                cmds: rx,
                events: wev_tx.clone(),
                opener: opener.clone(),
                rate,
                quality: cfg.resampler,
                published: published.clone(),
                render: render_handle.clone(),
            };
            threads.push(
                std::thread::Builder::new()
                    .name(format!("tonearm-decode-{slot}"))
                    .spawn(move || w.run())?,
            );
        }

        output.start(out_rx, output_shared.clone())?;

        let state = Arc::new(AtomicU8::new(0));
        let (ctl_tx, ctl_rx) = mpsc::channel();
        let controller = Controller {
            rate,
            ctl: ctl_rx,
            render: cmd_tx,
            render_thread: render_handle,
            notes: note_rx,
            workers: [worker_tx.remove(0), worker_tx.remove(0)],
            worker_events: wev_rx,
            events: ev_tx,
            state: state.clone(),
            generation: 0,
            slots: [SlotInfo::default(), SlotInfo::default()],
            current: None,
            next: None,
            last_state: PlayState::Stopped,
            wants_play: false,
            activations: 0,
            dsp: dsp_ctl,
            published: published.clone(),
        };
        threads.push(
            std::thread::Builder::new()
                .name("tonearm-ctl".into())
                .spawn(move || controller.run())?,
        );

        Ok((
            Engine {
                ctl: ctl_tx,
                rate,
                output,
                output_shared,
                published,
                tempo,
                state,
                threads,
            },
            ev_rx,
        ))
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Starts `item` at `start_ms`, replacing whatever plays. With `play = false`
    /// it is loaded paused (e.g. restoring a queue after a restart).
    pub fn load(&self, item: PlayItem, start_ms: u64, play: bool) {
        let _ = self.ctl.send(Ctl::Load {
            item,
            start_ms,
            play,
        });
    }

    /// Sets or clears the item that follows the current one.
    pub fn set_next(&self, item: Option<PlayItem>) {
        let _ = self.ctl.send(Ctl::SetNext(item));
    }

    pub fn play(&self) {
        let _ = self.ctl.send(Ctl::Play);
    }
    pub fn pause(&self) {
        let _ = self.ctl.send(Ctl::Pause);
    }
    pub fn toggle(&self) {
        let _ = self.ctl.send(Ctl::Toggle);
    }
    pub fn stop(&self) {
        let _ = self.ctl.send(Ctl::Stop);
    }
    pub fn seek(&self, ms: u64) {
        let _ = self.ctl.send(Ctl::Seek(ms));
    }
    pub fn set_transitions(&self, t: Transitions) {
        let _ = self.ctl.send(Ctl::Transitions(t));
    }

    /// Applies a processing profile (or the global bypass) without a gap.
    pub fn set_dsp(&self, cfg: &DspConfig, bypass: bool) {
        let _ = self.ctl.send(Ctl::Dsp(Box::new(cfg.clone()), bypass));
    }

    /// Speed (0.5–3.0) and pitch (semitones, ±12); 1.0 and 0 are bit-exact
    /// from the next track change or seek.
    pub fn set_tempo(&self, speed: f32, pitch_semitones: f32) {
        self.tempo
            .speed_bits
            .store(speed.clamp(0.5, 3.0).to_bits(), Ordering::Relaxed);
        self.tempo.pitch_bits.store(
            pitch_semitones.clamp(-12.0, 12.0).to_bits(),
            Ordering::Relaxed,
        );
    }

    pub fn set_skip_silence(&self, on: bool) {
        self.tempo.skip_silence.store(on, Ordering::Relaxed);
    }

    /// Master volume 0–1, smoothed in the output callback.
    pub fn set_volume(&self, v: f32) {
        self.output_shared.set_volume(v);
    }

    pub fn state(&self) -> PlayState {
        u8_to_state(self.state.load(Ordering::Relaxed))
    }

    /// `(key, position_ms)` of what is currently audible.
    pub fn position(&self) -> Option<(u64, u64)> {
        if self.state() == PlayState::Stopped {
            return None;
        }
        let key = self.published.key.load(Ordering::Relaxed);
        let frames = self.published.frames.load(Ordering::Relaxed);
        Some((key, frames * 1000 / u64::from(self.rate)))
    }

    pub fn stats(&self) -> Stats {
        Stats {
            underruns: self.output_shared.underruns.load(Ordering::Relaxed),
            frames_out: self.output_shared.frames_out.load(Ordering::Relaxed),
            output_reconnects: self.output_shared.reconnects.load(Ordering::Relaxed),
            device_xruns: self.output_shared.device_xruns.load(Ordering::Relaxed),
            clock_faults: self.output_shared.clock_faults.load(Ordering::Relaxed),
            latency_frames: self.output_shared.latency_frames.load(Ordering::Relaxed),
        }
    }

    /// True if the output device reported an error (e.g. it was unplugged).
    pub fn output_failed(&self) -> bool {
        self.output_shared.failed.load(Ordering::Relaxed)
    }

    /// Stops all threads and the output.
    pub fn shutdown(mut self) {
        let _ = self.ctl.send(Ctl::Shutdown);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.output.stop();
    }
}

#[derive(Debug, Default, Clone)]
struct SlotInfo {
    item: Option<PlayItem>,
    generation: u32,
}

struct Controller {
    rate: u32,
    ctl: Receiver<Ctl>,
    render: rtrb::Producer<RenderCmd>,
    render_thread: std::thread::Thread,
    notes: rtrb::Consumer<RenderNote>,
    workers: [Sender<WorkerCmd>; 2],
    worker_events: Receiver<WorkerEvent>,
    events: Sender<Event>,
    state: Arc<AtomicU8>,
    generation: u32,
    slots: [SlotInfo; 2],
    current: Option<usize>,
    next: Option<usize>,
    last_state: PlayState,
    wants_play: bool,
    /// `RenderCmd::Activate` sent (see `RenderNote::Idle`).
    activations: u64,
    dsp: tonearm_dsp::DspControl,
    published: Arc<Published>,
}

impl Controller {
    fn send(&mut self, cmd: RenderCmd) {
        // The command ring is large; a full ring means the render thread is gone.
        if self.render.push(cmd).is_err() {
            tracing::error!("render command ring full");
        }
        self.render_thread.unpark();
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn set_state(&mut self, s: PlayState) {
        self.state.store(state_to_u8(s), Ordering::Relaxed);
        if s != self.last_state {
            // Buffering flaps during an underrun storm: debug only.
            if matches!(s, PlayState::Buffering) || self.last_state == PlayState::Buffering {
                tracing::debug!(from = ?self.last_state, to = ?s, "engine state");
            } else {
                tracing::info!(from = ?self.last_state, to = ?s, "engine state");
            }
            self.last_state = s;
            self.emit(Event::State(s));
        }
    }

    fn next_gen(&mut self) -> u32 {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.generation
    }

    fn load_worker(&mut self, slot: usize, item: &PlayItem, start_ms: u64) -> u32 {
        let generation = self.next_gen();
        self.slots[slot] = SlotInfo {
            item: Some(item.clone()),
            generation,
        };
        let _ = self.workers[slot].send(WorkerCmd::Load {
            generation,
            locator: item.locator.clone(),
            extension: item.extension.clone(),
            start_ms,
        });
        generation
    }

    fn prepare_next(&mut self, item: PlayItem) {
        let Some(cur) = self.current else { return };
        let slot = 1 - cur;
        let generation = self.load_worker(slot, &item, 0);
        tracing::debug!(key = item.key, slot, generation, "prepare next");
        self.send(RenderCmd::Prepare {
            slot,
            key: item.key,
            generation,
            allow_crossfade: item.allow_crossfade,
            gain: item.gain(),
        });
        self.next = Some(slot);
    }

    fn handle(&mut self, c: Ctl) -> bool {
        match c {
            Ctl::Load {
                item,
                start_ms,
                play,
            } => {
                let slot = self.current.map_or(0, |c| 1 - c);
                if let Some(n) = self.next.take() {
                    let _ = self.workers[n].send(WorkerCmd::Idle);
                }
                let generation = self.load_worker(slot, &item, start_ms);
                tracing::debug!(key = item.key, slot, generation, start_ms, play, "load");
                let start_frame = start_ms * u64::from(self.rate) / 1000;
                self.activations += 1;
                self.send(RenderCmd::Activate {
                    slot,
                    key: item.key,
                    generation,
                    start_frame,
                    play,
                    gain: item.gain(),
                });
                if let Some(old) = self.current {
                    let _ = self.workers[old].send(WorkerCmd::Idle);
                }
                self.current = Some(slot);
                self.wants_play = play;
                self.set_state(if play {
                    PlayState::Playing
                } else {
                    PlayState::Paused
                });
            }
            Ctl::SetNext(item) => match item {
                Some(item) => self.prepare_next(item),
                None => {
                    if let Some(n) = self.next.take() {
                        self.send(RenderCmd::Unprepare { slot: n });
                        let _ = self.workers[n].send(WorkerCmd::Idle);
                        self.slots[n].item = None;
                    }
                }
            },
            Ctl::Play => {
                if self.current.is_some() {
                    self.wants_play = true;
                    self.send(RenderCmd::Play);
                    self.set_state(PlayState::Playing);
                }
            }
            Ctl::Pause => {
                if self.current.is_some() {
                    self.wants_play = false;
                    self.send(RenderCmd::Pause);
                    self.set_state(PlayState::Paused);
                }
            }
            Ctl::Toggle => {
                return self.handle(if self.wants_play {
                    Ctl::Pause
                } else {
                    Ctl::Play
                });
            }
            Ctl::Stop => {
                self.send(RenderCmd::Stop);
                for w in &self.workers {
                    let _ = w.send(WorkerCmd::Idle);
                }
                self.current = None;
                self.next = None;
                self.wants_play = false;
                self.set_state(PlayState::Stopped);
            }
            Ctl::Seek(ms) => {
                if let Some(cur) = self.current
                    && let Some(item) = self.slots[cur].item.clone()
                {
                    let generation = self.load_worker(cur, &item, ms);
                    let start_frame = ms * u64::from(self.rate) / 1000;
                    self.send(RenderCmd::Seek {
                        slot: cur,
                        generation,
                        start_frame,
                    });
                    // The prepared next item stays valid (its pre-buffer starts
                    // at 0); the render reports `Abandoned` if a crossfade into
                    // it had begun and it must be prepared again.
                }
            }
            Ctl::Transitions(t) => {
                self.published
                    .smart
                    .store(t.smart && t.crossfade, Ordering::Relaxed);
                let ft = frame_transitions(&t, self.rate);
                self.send(RenderCmd::Transitions(ft));
            }
            Ctl::Dsp(cfg, bypass) => {
                self.dsp.set(&cfg, bypass);
                self.render_thread.unpark();
            }
            Ctl::Shutdown => {
                self.send(RenderCmd::Shutdown);
                for w in &self.workers {
                    let _ = w.send(WorkerCmd::Shutdown);
                }
                return false;
            }
        }
        true
    }

    fn key_of(&self, slot: usize) -> Option<u64> {
        self.slots[slot].item.as_ref().map(|i| i.key)
    }

    fn on_note(&mut self, n: RenderNote) {
        match n {
            RenderNote::Started { slot, key } => {
                // Notes trail the audio by the output latency; a slot reloaded in the
                // meantime makes this one stale.
                if self.key_of(slot) != Some(key) {
                    tracing::debug!(key, slot, now = ?self.key_of(slot), "stale started note");
                    return;
                }
                // The slot was current, but a load has moved playback to the
                // other one since (two quick skips: this item's first audio
                // reached the device after the second load). Reporting it
                // would send the player back to the skipped item.
                if Some(slot) != self.current && Some(slot) != self.next {
                    tracing::debug!(key, slot, "superseded started note");
                    return;
                }
                tracing::debug!(key, slot, "started");
                if Some(slot) == self.next {
                    // A transition began: the next item is now current.
                    self.next = None;
                    self.current = Some(slot);
                }
                self.emit(Event::TrackStarted { key });
                self.emit(Event::NeedNext { after: key });
            }
            RenderNote::Ended {
                key,
                rendered,
                reason,
            } => {
                let listened_ms = rendered * 1000 / u64::from(self.rate);
                self.emit(Event::TrackEnded {
                    key,
                    listened_ms,
                    reason,
                });
            }
            RenderNote::Starved { key } => {
                if self.wants_play && self.key_of(self.current.unwrap_or(0)) == Some(key) {
                    self.set_state(PlayState::Buffering);
                }
            }
            RenderNote::Fed { .. } => {
                if self.wants_play {
                    self.set_state(PlayState::Playing);
                }
            }
            RenderNote::Paused => {}
            RenderNote::Abandoned { slot } => {
                if self.current == Some(slot) {
                    // The Started note of the crossfade was handled already:
                    // the outgoing item is current again.
                    self.current = Some(1 - slot);
                    self.next = Some(slot);
                    if let Some(key) = self.key_of(1 - slot) {
                        self.emit(Event::TrackStarted { key });
                    }
                }
                if self.next == Some(slot)
                    && let Some(item) = self.slots[slot].item.clone()
                {
                    self.prepare_next(item);
                }
            }
            // Stale: a load was sent after the render went idle.
            RenderNote::Idle { activations } if activations != self.activations => {
                tracing::debug!("stale idle note ignored (a load followed it)");
            }
            RenderNote::Idle { .. } => {
                self.current = None;
                self.next = None;
                self.wants_play = false;
                self.set_state(PlayState::Stopped);
            }
        }
    }

    fn on_worker(&mut self, e: WorkerEvent) {
        match e {
            WorkerEvent::Opened {
                slot,
                generation,
                duration_ms,
            } => {
                if self.slots[slot].generation == generation
                    && let Some(key) = self.key_of(slot)
                {
                    self.emit(Event::Duration { key, duration_ms });
                }
            }
            WorkerEvent::Failed {
                slot,
                generation,
                message,
            } => {
                if self.slots[slot].generation == generation
                    && let Some(key) = self.key_of(slot)
                {
                    self.emit(Event::Error { key, message });
                }
            }
        }
    }

    fn run(mut self) {
        loop {
            match self.ctl.recv_timeout(Duration::from_millis(4)) {
                Ok(c) => {
                    // A burst of seeks (repeated clicks, key repeat, a remote)
                    // collapses into the last one: each would reposition the
                    // decoder for audio nobody hears.
                    let mut c = c;
                    loop {
                        match self.ctl.try_recv() {
                            Ok(Ctl::Seek(ms)) if matches!(c, Ctl::Seek(_)) => c = Ctl::Seek(ms),
                            Ok(other) => {
                                if !self.handle(c) {
                                    return;
                                }
                                c = other;
                            }
                            Err(_) => break,
                        }
                    }
                    if !self.handle(c) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.handle(Ctl::Shutdown);
                    return;
                }
            }
            // Worker events first: a decoder reports a failure before it queues the
            // end marker, so the error precedes the resulting end/stop notes.
            while let Ok(e) = self.worker_events.try_recv() {
                self.on_worker(e);
            }
            while let Ok(n) = self.notes.pop() {
                self.on_note(n);
            }
            self.dsp.flush();
        }
    }
}
