//! The render thread: mixes the current and next voice into the output ring.
//!
//! Real-time rules (ARCHITECTURE.md §7.2): after start-up this thread does not
//! allocate, free, lock or log. It talks to the rest of the engine only
//! through wait-free rings and atomics. When there is nothing to do it parks
//! briefly (the controller unparks it on new commands).
//!
//! Transitions:
//! * **Gapless** — when the current voice reaches end of stream inside a block,
//!   the remaining frames of that block come from the next voice: a
//!   sample-exact splice.
//! * **Crossfade** — when the current track's length is known and both items
//!   allow it, the next voice starts `fade_in` frames before the end and the
//!   current one fades out over its last `fade_out` frames; both fades end
//!   together at the end of the current track (A16 §5).
//! * **Transport fades** — short ramps on pause/resume/seek/skip to avoid clicks.

use crate::CHANNELS;
use crate::curves::{Curve, Envelope};
use crate::output::OutputShared;
use crate::pool::{Chunk, RenderSide};
use rtrb::{Consumer, Producer};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub(crate) const BLOCK: usize = 256;

/// Notes waiting for the device to play the audio they refer to.
const PENDING: usize = 64;

/// Transition settings in frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FrameTransitions {
    pub crossfade: bool,
    pub fade_out: u64,
    pub fade_in: u64,
    pub out_curve: Curve,
    pub in_curve: Curve,
    pub transport: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RenderCmd {
    /// Make `slot` the current voice, starting at `start_frame` (track position).
    Activate {
        slot: usize,
        key: u64,
        generation: u32,
        start_frame: u64,
        play: bool,
    },
    /// Arm `slot` as the next voice.
    Prepare {
        slot: usize,
        key: u64,
        generation: u32,
        allow_crossfade: bool,
    },
    Unprepare {
        slot: usize,
    },
    /// The current voice restarts at `start_frame` with new data (`generation`).
    Seek {
        slot: usize,
        generation: u32,
        start_frame: u64,
    },
    Play,
    Pause,
    Stop,
    Transitions(FrameTransitions),
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Reached its end (or crossfaded into the next track).
    Finished,
    /// Replaced by another item (manual skip, new playback).
    Skipped,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RenderNote {
    Started {
        slot: usize,
        key: u64,
    },
    Ended {
        key: u64,
        rendered: u64,
        reason: EndReason,
    },
    Starved {
        key: u64,
    },
    Fed {
        key: u64,
    },
    Paused,
    Idle,
}

/// Position published for the controller/UI.
#[derive(Debug, Default)]
pub(crate) struct Published {
    pub key: AtomicU64,
    /// Track position in frames of what is being heard (output ring latency subtracted).
    pub frames: AtomicU64,
    /// Per-slot total length in output frames (`u64::MAX` = unknown), written by decoders.
    pub totals: [AtomicU64; 2],
    /// Per-slot generation the total belongs to.
    pub total_gens: [AtomicU64; 2],
}

enum Read {
    Frame(f32, f32),
    Starved,
    End { error: bool },
}

struct Voice {
    io: RenderSide,
    key: u64,
    generation: u32,
    armed: bool,
    started: bool,
    eos: bool,
    starved: bool,
    allow_crossfade: bool,
    chunk: Option<Box<Chunk>>,
    pos: usize,
    played: u64,
    rendered: u64,
    env: Option<Envelope>,
    xfade_started: bool,
    /// `Started` was noted (on the first frame actually rendered).
    announced: bool,
}

impl Voice {
    fn new(io: RenderSide) -> Self {
        Voice {
            io,
            key: 0,
            generation: 0,
            armed: false,
            started: false,
            eos: false,
            starved: false,
            allow_crossfade: false,
            chunk: None,
            pos: 0,
            played: 0,
            rendered: 0,
            env: None,
            xfade_started: false,
            announced: false,
        }
    }

    fn drop_chunk(&mut self) {
        if let Some(c) = self.chunk.take() {
            self.io.recycle(c);
        }
        self.pos = 0;
    }

    /// Discards everything queued for older generations.
    fn reset(&mut self, key: u64, generation: u32, played: u64) {
        self.drop_chunk();
        self.key = key;
        self.generation = generation;
        self.armed = true;
        self.started = false;
        self.eos = false;
        self.starved = false;
        self.played = played;
        self.rendered = 0;
        self.env = None;
        self.xfade_started = false;
        self.announced = false;
    }

    fn disarm(&mut self) {
        self.drop_chunk();
        self.armed = false;
        self.started = false;
        self.env = None;
    }

    #[inline]
    fn read(&mut self) -> Read {
        loop {
            if self.eos {
                return Read::End { error: false };
            }
            if self.chunk.is_none() {
                match self.io.filled.pop() {
                    Ok(c) if c.generation != self.generation => {
                        self.io.recycle(c);
                        continue;
                    }
                    Ok(c) if c.eos => {
                        let error = c.error;
                        self.io.recycle(c);
                        self.eos = true;
                        return Read::End { error };
                    }
                    Ok(c) => {
                        self.chunk = Some(c);
                        self.pos = 0;
                    }
                    Err(_) => return Read::Starved,
                }
            }
            let c = self.chunk.as_ref().expect("set above");
            if self.pos < c.frames * CHANNELS {
                let (l, r) = (c.data[self.pos], c.data[self.pos + 1]);
                self.pos += CHANNELS;
                return Read::Frame(l, r);
            }
            self.drop_chunk();
        }
    }

    #[inline]
    fn gain(&mut self) -> f32 {
        match &mut self.env {
            Some(e) if !e.finished() => e.next(),
            Some(e) => e.final_gain(),
            None => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Transport {
    Stopped,
    Playing,
    Pausing,
    Paused,
}

pub(crate) struct Render {
    voices: [Voice; 2],
    current: Option<usize>,
    transport: Transport,
    master: Envelope,
    master_on: bool,
    tr: FrameTransitions,
    cmds: Consumer<RenderCmd>,
    notes: Producer<RenderNote>,
    out: Producer<f32>,
    out_capacity: usize,
    published: Arc<Published>,
    output: Arc<OutputShared>,
    block: [f32; BLOCK * CHANNELS],
    /// Frames pushed into the output ring so far.
    produced: u64,
    /// Offset of the frame being rendered inside the current block.
    cursor: u64,
    /// FIFO of `(output frame, note)`: a note is released once the device has
    /// pulled every frame before it, so events match what is heard.
    pending: [(u64, RenderNote); PENDING],
    pending_head: usize,
    pending_len: usize,
    /// The voice that ended at the last transition: `(key, frames played)`.
    /// Its tail may still be in the output ring, which `publish` accounts for.
    previous: Option<(u64, u64)>,
}

impl Render {
    pub fn new(
        slots: [RenderSide; 2],
        cmds: Consumer<RenderCmd>,
        notes: Producer<RenderNote>,
        out: Producer<f32>,
        published: Arc<Published>,
        output: Arc<OutputShared>,
        tr: FrameTransitions,
    ) -> Self {
        let [a, b] = slots;
        let out_capacity = out.buffer().capacity();
        Render {
            voices: [Voice::new(a), Voice::new(b)],
            current: None,
            transport: Transport::Stopped,
            master: Envelope::new(Curve::Linear, true, 1),
            master_on: false,
            tr,
            cmds,
            notes,
            out,
            out_capacity,
            published,
            output,
            block: [0.0; BLOCK * CHANNELS],
            produced: 0,
            cursor: 0,
            pending: [(0, RenderNote::Idle); PENDING],
            pending_head: 0,
            pending_len: 0,
            previous: None,
        }
    }

    /// Queues a note, stamped with the output frame it refers to.
    #[inline]
    fn note(&mut self, n: RenderNote) {
        if self.pending_len == PENDING {
            // Full (device stalled): release the oldest early rather than block or drop.
            self.release_one();
        }
        let i = (self.pending_head + self.pending_len) % PENDING;
        self.pending[i] = (self.produced + self.cursor, n);
        self.pending_len += 1;
    }

    fn release_one(&mut self) {
        let (_, n) = self.pending[self.pending_head];
        self.pending_head = (self.pending_head + 1) % PENDING;
        self.pending_len -= 1;
        // The notes ring is sized generously; if the controller is stalled, dropping
        // a note is preferable to blocking the audio path.
        let _ = self.notes.push(n);
    }

    /// Notes `Started` on a voice's first rendered frame, so an item that fails
    /// before producing audio is never reported as started.
    #[inline]
    fn heard(&mut self, slot: usize) {
        let v = &mut self.voices[slot];
        if !v.announced {
            v.announced = true;
            let key = v.key;
            self.note(RenderNote::Started { slot, key });
        }
    }

    /// Releases the notes whose audio the device has reached.
    fn flush_notes(&mut self) {
        let heard = self.output.frames_out.load(Ordering::Relaxed);
        let failed = self.output.failed.load(Ordering::Relaxed);
        while self.pending_len > 0 && (failed || self.pending[self.pending_head].0 <= heard) {
            self.release_one();
        }
    }

    fn total(&self, slot: usize) -> Option<u64> {
        let v = &self.voices[slot];
        let generation = self.published.total_gens[slot].load(Ordering::Acquire);
        let t = self.published.totals[slot].load(Ordering::Acquire);
        (generation == u64::from(v.generation) && t != u64::MAX).then_some(t)
    }

    fn end_current(&mut self, reason: EndReason) {
        if let Some(c) = self.current.take() {
            let v = &mut self.voices[c];
            let (key, rendered) = (v.key, v.rendered);
            v.disarm();
            self.note(RenderNote::Ended {
                key,
                rendered,
                reason,
            });
        }
    }

    fn handle(&mut self, cmd: RenderCmd) -> bool {
        match cmd {
            RenderCmd::Activate {
                slot,
                key,
                generation,
                start_frame,
                play,
            } => {
                let other = 1 - slot;
                if self.current.is_some() {
                    self.end_current(EndReason::Skipped);
                }
                self.voices[other].disarm();
                self.previous = None;
                let tr = self.tr.transport;
                let v = &mut self.voices[slot];
                v.reset(key, generation, start_frame);
                v.started = true;
                v.env = (tr > 0).then(|| Envelope::new(Curve::Linear, true, tr));
                self.current = Some(slot);
                if play {
                    self.set_playing();
                } else {
                    self.transport = Transport::Paused;
                    self.output.expecting.store(false, Ordering::Relaxed);
                }
            }
            RenderCmd::Prepare {
                slot,
                key,
                generation,
                allow_crossfade,
            } => {
                if Some(slot) != self.current {
                    let v = &mut self.voices[slot];
                    v.reset(key, generation, 0);
                    v.allow_crossfade = allow_crossfade;
                }
            }
            RenderCmd::Unprepare { slot } => {
                if Some(slot) != self.current {
                    self.voices[slot].disarm();
                }
            }
            RenderCmd::Seek {
                slot,
                generation,
                start_frame,
            } => {
                if Some(slot) == self.current {
                    self.previous = None;
                    self.output.expecting.store(false, Ordering::Relaxed);
                    let tr = self.tr.transport;
                    let v = &mut self.voices[slot];
                    let (key, rendered, announced) = (v.key, v.rendered, v.announced);
                    v.reset(key, generation, start_frame);
                    v.rendered = rendered;
                    v.announced = announced;
                    v.started = true;
                    v.env = (tr > 0).then(|| Envelope::new(Curve::Linear, true, tr));
                    // A crossfade in progress is abandoned; the controller re-prepares the next item.
                    self.voices[1 - slot].disarm();
                }
            }
            RenderCmd::Play => {
                if self.current.is_some() && self.transport != Transport::Playing {
                    self.set_playing();
                }
            }
            RenderCmd::Pause => {
                if self.transport == Transport::Playing {
                    if self.tr.transport > 0 {
                        self.master = Envelope::new(Curve::Linear, false, self.tr.transport);
                        self.master_on = true;
                        self.transport = Transport::Pausing;
                    } else {
                        self.paused();
                    }
                }
            }
            RenderCmd::Stop => {
                self.end_current(EndReason::Stopped);
                for v in &mut self.voices {
                    v.disarm();
                }
                self.transport = Transport::Stopped;
                self.output.expecting.store(false, Ordering::Relaxed);
            }
            RenderCmd::Transitions(t) => self.tr = t,
            RenderCmd::Shutdown => return false,
        }
        true
    }

    fn set_playing(&mut self) {
        if self.tr.transport > 0 {
            self.master = Envelope::new(Curve::Linear, true, self.tr.transport);
            self.master_on = true;
        } else {
            self.master_on = false;
        }
        self.transport = Transport::Playing;
        // Set once audio flows again: waiting for a new track's first data is not an underrun.
        self.output.expecting.store(false, Ordering::Relaxed);
    }

    fn paused(&mut self) {
        self.transport = Transport::Paused;
        self.master_on = false;
        self.output.expecting.store(false, Ordering::Relaxed);
        self.note(RenderNote::Paused);
    }

    /// Main loop. Returns on `Shutdown`.
    pub fn run(mut self) {
        loop {
            self.flush_notes();
            while let Ok(cmd) = self.cmds.pop() {
                if !self.handle(cmd) {
                    return;
                }
            }
            let producing = matches!(self.transport, Transport::Playing | Transport::Pausing)
                && self.current.is_some();
            if !producing || self.out.slots() < BLOCK * CHANNELS {
                std::thread::park_timeout(Duration::from_millis(2));
                continue;
            }
            let frames = self.render_block();
            self.cursor = 0;
            for &s in &self.block[..frames * CHANNELS] {
                let _ = self.out.push(s);
            }
            self.produced += frames as u64;
            if frames > 0 && self.transport == Transport::Playing {
                self.output.expecting.store(true, Ordering::Relaxed);
            }
            self.publish();
            if frames == 0 {
                std::thread::park_timeout(Duration::from_millis(2));
            }
        }
    }

    fn publish(&self) {
        if let Some(c) = self.current {
            let v = &self.voices[c];
            let buffered = ((self.out_capacity - self.out.slots()) / CHANNELS) as u64;
            let (key, frames) = match self.previous {
                // Still hearing the tail of the previous track.
                Some((key, played)) if v.played < buffered => {
                    (key, played.saturating_sub(buffered - v.played))
                }
                _ => (v.key, v.played.saturating_sub(buffered)),
            };
            self.published.key.store(key, Ordering::Relaxed);
            self.published.frames.store(frames, Ordering::Relaxed);
        }
    }

    /// Renders up to one block. Returns frames produced (may be fewer when starved or ended).
    fn render_block(&mut self) -> usize {
        let mut n = 0;
        while n < BLOCK {
            self.cursor = n as u64;
            let Some(c) = self.current else { break };
            let nx = 1 - c;

            // Crossfade triggers, evaluated per frame so they are sample-exact.
            if self.tr.crossfade
                && self.voices[nx].armed
                && self.voices[nx].allow_crossfade
                && !self.voices[nx].started
                && let Some(total) = self.total(c)
            {
                let remaining = total.saturating_sub(self.voices[c].played);
                let fade_in = self.tr.fade_in.max(1);
                let fade_out = self.tr.fade_out;
                if fade_out > 0 && remaining <= fade_out && !self.voices[c].xfade_started {
                    self.voices[c].env =
                        Some(Envelope::new(self.tr.out_curve, false, remaining.max(1)));
                    self.voices[c].xfade_started = true;
                }
                if remaining <= fade_in {
                    let v = &mut self.voices[nx];
                    v.started = true;
                    v.env = Some(Envelope::new(self.tr.in_curve, true, remaining.max(1)));
                }
            }

            let (mut l, mut r);
            match self.voices[c].read() {
                Read::Frame(a, b) => {
                    let g = self.voices[c].gain();
                    l = a * g;
                    r = b * g;
                    self.heard(c);
                    let v = &mut self.voices[c];
                    v.played += 1;
                    v.rendered += 1;
                    if v.starved {
                        v.starved = false;
                        let key = v.key;
                        self.note(RenderNote::Fed { key });
                    }
                }
                Read::Starved => {
                    let v = &mut self.voices[c];
                    if !v.starved {
                        v.starved = true;
                        let key = v.key;
                        self.note(RenderNote::Starved { key });
                    }
                    break;
                }
                Read::End { error } => {
                    let reason = if error {
                        EndReason::Error
                    } else {
                        EndReason::Finished
                    };
                    let next_ready = self.voices[nx].armed;
                    let (key, rendered) = (self.voices[c].key, self.voices[c].rendered);
                    self.previous = Some((key, self.voices[c].played));
                    self.voices[c].disarm();
                    self.note(RenderNote::Ended {
                        key,
                        rendered,
                        reason,
                    });
                    if next_ready {
                        self.voices[nx].started = true;
                        // Gapless splice: continue this same output frame from the next voice.
                        self.current = Some(nx);
                        continue;
                    }
                    self.current = None;
                    self.transport = Transport::Stopped;
                    self.output.expecting.store(false, Ordering::Relaxed);
                    self.note(RenderNote::Idle);
                    break;
                }
            }

            // Overlap: mix the next voice while it fades in.
            if self.voices[nx].started
                && self.voices[nx].armed
                && let Read::Frame(a, b) = self.voices[nx].read()
            {
                self.heard(nx);
                let g = self.voices[nx].gain();
                l += a * g;
                r += b * g;
                self.voices[nx].played += 1;
                self.voices[nx].rendered += 1;
            }

            if self.master_on {
                let g = self.master.next();
                l *= g;
                r *= g;
            }
            self.block[n * CHANNELS] = l;
            self.block[n * CHANNELS + 1] = r;
            n += 1;

            if self.transport == Transport::Pausing && self.master.finished() {
                self.paused();
                break;
            }
            if self.master_on && self.transport == Transport::Playing && self.master.finished() {
                self.master_on = false;
            }
        }
        n
    }
}
