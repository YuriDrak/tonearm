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
//!   Stop, skip and seek while playing first fade the current audio out, then
//!   apply the command (commands arriving meanwhile are queued in order).
//! * **Smart fades** — with crossfade on, the decoders analyse each track's
//!   RMS envelope ahead of playback; the crossfade then ends where the
//!   outgoing track's quiet tail starts and the incoming track skips its
//!   leading silence. Without analysis it falls back to the fixed fades.
//!
//! After the mix (ARCHITECTURE.md §7.4): skip silence → speed/pitch → DSP
//! chain → output ring. ReplayGain is a per-voice gain applied before the mix.

use crate::CHANNELS;
use crate::curves::{Curve, Envelope};
use crate::output::OutputShared;
use crate::pool::{Chunk, RenderSide};
use rtrb::{Consumer, Producer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;
use tonearm_dsp::Chain;
use tonearm_dsp::silence::SilenceSkipper;
use tonearm_dsp::stretch::Tempo;

pub(crate) const BLOCK: usize = 256;

/// Commands held while the current audio fades out before a stop/skip/seek.
const DEFERRED: usize = 32;
/// Input→output frame checkpoints kept for note timing.
const CHECKPOINTS: usize = 128;
/// When a smart-fade tail is learned too late, fade out over at least this long.
const LATE_TAIL_FADE_MS: u64 = 1500;

/// Speed/pitch and skip-silence settings shared with the controller (atomics).
#[derive(Debug)]
pub(crate) struct TempoShared {
    pub speed_bits: AtomicU32,
    pub pitch_bits: AtomicU32,
    pub skip_silence: AtomicBool,
}

impl Default for TempoShared {
    fn default() -> Self {
        TempoShared {
            speed_bits: AtomicU32::new(1.0f32.to_bits()),
            pitch_bits: AtomicU32::new(0.0f32.to_bits()),
            skip_silence: AtomicBool::new(false),
        }
    }
}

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
    pub smart: bool,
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
        gain: f32,
    },
    /// Arm `slot` as the next voice.
    Prepare {
        slot: usize,
        key: u64,
        generation: u32,
        allow_crossfade: bool,
        gain: f32,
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
    /// Nothing is playing any more. `activations` counts the `Activate`
    /// commands handled before: the note is delayed until the end is
    /// audible, and a load sent meanwhile makes it stale.
    Idle {
        activations: u64,
    },
    /// A seek ended a crossfade: the next voice in `slot` was dropped and
    /// must be prepared again.
    Abandoned {
        slot: usize,
    },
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
    /// Smart fades: first audible frame (`u64::MAX` = unknown) and generation.
    pub leads: [AtomicU64; 2],
    pub lead_gens: [AtomicU64; 2],
    /// Smart fades: frame where the quiet tail starts (`u64::MAX` = none/unknown).
    pub tails: [AtomicU64; 2],
    pub tail_gens: [AtomicU64; 2],
    /// Generation each slot's decoder is working on (analysis threads stop when it moves on).
    pub load_gens: [AtomicU64; 2],
    /// Smart fades are on: decoders also analyse whole local tracks in the background.
    pub smart: AtomicBool,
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
    /// ReplayGain (linear, 1.0 = none).
    rg: f32,
    /// Smart fade: where this track's transition ends, fixed once known.
    smart_end: Option<u64>,
    /// Leading frames still to discard (smart fade lead-in trim).
    skip_left: u64,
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
            rg: 1.0,
            skip_left: 0,
            smart_end: None,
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
        self.skip_left = 0;
        self.smart_end = None;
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
            if self.skip_left > 0 && self.pos < c.frames * CHANNELS {
                let n = ((c.frames * CHANNELS - self.pos) / CHANNELS).min(self.skip_left as usize);
                self.pos += n * CHANNELS;
                self.skip_left -= n as u64;
                self.played += n as u64;
                continue;
            }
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
        let g = match &mut self.env {
            Some(e) if !e.finished() => e.next(),
            Some(e) => e.final_gain(),
            None => 1.0,
        };
        g * self.rg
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
    /// `Activate` commands handled (see [`RenderNote::Idle`]).
    activations: u64,
    dsp: Chain,
    tempo: Tempo,
    tempo_shared: Arc<TempoShared>,
    skip: SilenceSkipper,
    rate: u32,
    /// Processed audio on its way to the ring.
    stage: [f32; BLOCK * CHANNELS],
    /// Frames rendered by the mixer (input side of the variable-rate stages).
    in_produced: u64,
    /// `(input frames, output frames)` after each block, for note timing.
    checkpoints: [(u64, u64); CHECKPOINTS],
    cp_head: usize,
    cp_len: usize,
    /// Commands waiting for the stop/skip/seek fade-out to finish.
    deferred: [Option<RenderCmd>; DEFERRED],
    deferred_len: usize,
    deferring: bool,
    /// After a seek: `(key, track frame)` published until the device reaches
    /// `hold_until` (ring frame index), so stale audio never shows as the
    /// new position.
    hold: Option<(u64, u64)>,
    hold_until: u64,
}

impl Render {
    #[allow(clippy::too_many_arguments)] // one-time wiring of the engine's rings and shared state
    pub fn new(
        slots: [RenderSide; 2],
        cmds: Consumer<RenderCmd>,
        notes: Producer<RenderNote>,
        out: Producer<f32>,
        published: Arc<Published>,
        output: Arc<OutputShared>,
        tr: FrameTransitions,
        dsp: Chain,
        tempo_shared: Arc<TempoShared>,
        rate: u32,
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
            pending: [(0, RenderNote::Paused); PENDING],
            pending_head: 0,
            pending_len: 0,
            previous: None,
            activations: 0,
            dsp,
            tempo: Tempo::new(rate, CHANNELS),
            tempo_shared,
            skip: SilenceSkipper::new(rate),
            rate,
            stage: [0.0; BLOCK * CHANNELS],
            in_produced: 0,
            checkpoints: [(0, 0); CHECKPOINTS],
            cp_head: 0,
            cp_len: 0,
            deferred: [None; DEFERRED],
            deferred_len: 0,
            deferring: false,
            hold: None,
            hold_until: 0,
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
        self.pending[i] = (self.in_produced + self.cursor, n);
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

    /// Output frame at which input frame `s` is heard (interpolated between
    /// the checkpoints recorded after each block).
    fn out_frame(&self, s: u64) -> u64 {
        let mut prev = (0u64, 0u64);
        for k in 0..self.cp_len {
            let (i, o) = self.checkpoints[(self.cp_head + k) % CHECKPOINTS];
            if i >= s {
                if i == prev.0 {
                    return o;
                }
                let t = (s.saturating_sub(prev.0)) as f64 / (i - prev.0) as f64;
                return prev.1 + ((o.saturating_sub(prev.1)) as f64 * t) as u64;
            }
            prev = (i, o);
        }
        // Newer than every checkpoint: not rendered yet (cannot happen) — hold it.
        if self.cp_len == 0 { s } else { u64::MAX }
    }

    /// Discards what speed/pitch still holds; notes that pointed into it are
    /// heard once the device reaches what was actually produced.
    fn drop_tempo(&mut self) {
        self.tempo.reset();
        let limit = self.produced + self.tempo.available() as u64 + self.dsp.latency() as u64;
        for k in 0..self.cp_len {
            let cp = &mut self.checkpoints[(self.cp_head + k) % CHECKPOINTS];
            cp.1 = cp.1.min(limit);
        }
    }

    fn checkpoint(&mut self) {
        let out =
            self.produced + self.tempo.buffered_out().round() as u64 + self.dsp.latency() as u64;
        let i = (self.cp_head + self.cp_len) % CHECKPOINTS;
        self.checkpoints[i] = (self.in_produced, out);
        if self.cp_len < CHECKPOINTS {
            self.cp_len += 1;
        } else {
            self.cp_head = (self.cp_head + 1) % CHECKPOINTS;
        }
    }

    /// Releases the notes whose audio the device has reached.
    fn flush_notes(&mut self) {
        let heard = self.output.heard_frames();
        let failed = self.output.failed.load(Ordering::Relaxed);
        while self.pending_len > 0
            && (failed || self.out_frame(self.pending[self.pending_head].0) <= heard)
        {
            self.release_one();
        }
    }

    fn total(&self, slot: usize) -> Option<u64> {
        let v = &self.voices[slot];
        let generation = self.published.total_gens[slot].load(Ordering::Acquire);
        let t = self.published.totals[slot].load(Ordering::Acquire);
        (generation == u64::from(v.generation) && t != u64::MAX).then_some(t)
    }

    /// Smart-fade data for `slot`'s current generation.
    fn smart_point(&self, slot: usize, tail: bool) -> Option<u64> {
        let (vals, gens) = if tail {
            (&self.published.tails, &self.published.tail_gens)
        } else {
            (&self.published.leads, &self.published.lead_gens)
        };
        let g = gens[slot].load(Ordering::Acquire);
        let v = vals[slot].load(Ordering::Acquire);
        (g == u64::from(self.voices[slot].generation) && v != u64::MAX).then_some(v)
    }

    /// Where the current track's crossfade should end.
    fn transition_end(&mut self, slot: usize) -> Option<u64> {
        let total = self.total(slot)?;
        if let Some(end) = self.voices[slot].smart_end {
            return Some(end.min(total));
        }
        if self.tr.smart
            && let Some(tail) = self.smart_point(slot, true)
        {
            let played = self.voices[slot].played;
            let end = if tail >= played + self.tr.fade_out {
                tail
            } else {
                // Learned late: leave a short fade from here rather than jumping.
                let late = LATE_TAIL_FADE_MS * u64::from(self.rate) / 1000;
                played + late.max(self.tr.fade_out)
            };
            self.voices[slot].smart_end = Some(end);
            return Some(end.min(total));
        }
        Some(total)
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
                gain,
            } => {
                self.activations += 1;
                self.drop_tempo();
                self.skip.reset();
                let other = 1 - slot;
                if self.current.is_some() {
                    self.end_current(EndReason::Skipped);
                }
                self.voices[other].disarm();
                self.previous = None;
                self.hold = None;
                let tr = self.tr.transport;
                let v = &mut self.voices[slot];
                v.reset(key, generation, start_frame);
                v.rg = gain;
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
                gain,
            } => {
                if Some(slot) != self.current {
                    let v = &mut self.voices[slot];
                    v.reset(key, generation, 0);
                    v.allow_crossfade = allow_crossfade;
                    v.rg = gain;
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
                let other = 1 - slot;
                if Some(slot) != self.current
                    && Some(other) == self.current
                    && self.voices[slot].armed
                    && self.voices[slot].started
                {
                    // Seek during a crossfade into the incoming track (the one
                    // the app already shows): the outgoing one ends here.
                    self.end_current(EndReason::Finished);
                    self.current = Some(slot);
                }
                if Some(slot) == self.current {
                    self.previous = None;
                    self.drop_tempo();
                    self.skip.reset();
                    self.dsp.reset_state();
                    self.output.expecting.store(false, Ordering::Relaxed);
                    // Everything already in the ring is stale: the device fades
                    // it out over a few ms and drops the rest.
                    self.output.flush_to.store(self.produced, Ordering::Relaxed);
                    let tr = self.tr.transport;
                    let v = &mut self.voices[slot];
                    let (key, rendered, announced) = (v.key, v.rendered, v.announced);
                    v.reset(key, generation, start_frame);
                    v.rendered = rendered;
                    v.announced = announced;
                    v.started = true;
                    v.env = (tr > 0).then(|| Envelope::new(Curve::Linear, true, tr));
                    self.hold = Some((key, start_frame));
                    self.hold_until = self.produced;
                    if self.voices[other].started {
                        // A crossfade into the next item was under way: drop it;
                        // the controller prepares it again.
                        self.voices[other].disarm();
                        self.note(RenderNote::Abandoned { slot: other });
                    }
                    if self.transport == Transport::Pausing {
                        self.paused();
                    }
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
                self.drop_tempo();
                self.skip.reset();
            }
            RenderCmd::Transitions(t) => self.tr = t,
            RenderCmd::Shutdown => return false,
        }
        true
    }

    /// Takes a command: applied now, or queued behind a fade-out when it
    /// would cut audible playback (stop, skip, seek).
    fn accept(&mut self, cmd: RenderCmd) -> bool {
        if matches!(cmd, RenderCmd::Shutdown) {
            return false;
        }
        if self.deferring {
            if self.deferred_len == DEFERRED {
                self.apply_deferred();
            } else {
                self.deferred[self.deferred_len] = Some(cmd);
                self.deferred_len += 1;
                return true;
            }
        }
        // A seek is not deferred: the output fades the stale audio itself
        // (`OutputShared::flush_to`), which is quicker and fades exactly what
        // is audible.
        let cuts = matches!(cmd, RenderCmd::Activate { .. } | RenderCmd::Stop);
        if cuts
            && self.transport == Transport::Playing
            && self.current.is_some()
            && self.tr.transport > 0
        {
            self.master = Envelope::new(Curve::Linear, false, self.tr.transport);
            self.master_on = true;
            self.deferring = true;
            self.deferred[0] = Some(cmd);
            self.deferred_len = 1;
            return true;
        }
        self.handle(cmd)
    }

    /// The fade-out finished: apply the held commands in order.
    fn apply_deferred(&mut self) {
        self.deferring = false;
        // Fade back in unless a command sets its own ramp (Activate/Play do).
        self.master = Envelope::new(Curve::Linear, true, self.tr.transport.max(1));
        self.master_on = true;
        let n = self.deferred_len;
        self.deferred_len = 0;
        for i in 0..n {
            if let Some(c) = self.deferred[i].take() {
                self.handle(c);
            }
        }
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
        // The faded-out remainder inside speed/pitch is silent: drop it.
        self.drop_tempo();
        self.output.expecting.store(false, Ordering::Relaxed);
        self.note(RenderNote::Paused);
    }

    fn sync_settings(&mut self) {
        let speed = f32::from_bits(self.tempo_shared.speed_bits.load(Ordering::Relaxed));
        let pitch = f32::from_bits(self.tempo_shared.pitch_bits.load(Ordering::Relaxed));
        self.tempo.set(speed, pitch);
        self.skip
            .set_enabled(self.tempo_shared.skip_silence.load(Ordering::Relaxed));
    }

    fn producing(&self) -> bool {
        matches!(self.transport, Transport::Playing | Transport::Pausing) && self.current.is_some()
    }

    /// Main loop. Returns on `Shutdown`.
    pub fn run(mut self) {
        loop {
            self.flush_notes();
            while let Ok(cmd) = self.cmds.pop() {
                if !self.accept(cmd) {
                    return;
                }
            }
            self.sync_settings();
            if self.deferring && (self.master.finished() || !self.producing()) {
                self.apply_deferred();
            }
            if !self.producing() {
                // End of the queue: let speed/pitch release what it still holds.
                self.tempo.finish();
                self.tempo.pump();
            }
            if !self.producing() && self.tempo.available() == 0 {
                // Plans still arrive while idle (the chain polls on every call).
                self.dsp.process(&mut [], CHANNELS);
                // A seek while paused moves the position too.
                self.publish();
                std::thread::park_timeout(Duration::from_millis(2));
                continue;
            }
            if self.out.slots() < BLOCK * CHANNELS {
                std::thread::park_timeout(Duration::from_millis(2));
                continue;
            }
            // Mix input blocks until a full output block is ready.
            let mut rendered_any = false;
            while self.tempo.available() < BLOCK
                && self.producing()
                && self.tempo.free_input() >= BLOCK
            {
                let frames = self.render_block();
                self.cursor = 0;
                if frames == 0 {
                    break;
                }
                rendered_any = true;
                let kept = self
                    .skip
                    .process(&mut self.block[..frames * CHANNELS], CHANNELS);
                let taken = self.tempo.push(&self.block[..kept * CHANNELS]);
                debug_assert_eq!(taken, kept);
                self.in_produced += frames as u64;
                self.checkpoint();
                if self.deferring && self.master.finished() {
                    self.apply_deferred();
                }
            }
            let want = (self.out.slots() / CHANNELS).min(BLOCK);
            let n = self.tempo.pull(&mut self.stage[..want * CHANNELS]);
            self.dsp.process(&mut self.stage[..n * CHANNELS], CHANNELS);
            for &s in &self.stage[..n * CHANNELS] {
                let _ = self.out.push(s);
            }
            self.produced += n as u64;
            if n > 0 && self.transport == Transport::Playing {
                self.output.expecting.store(true, Ordering::Relaxed);
            }
            self.publish();
            if n == 0 && !rendered_any && !(self.deferring && self.master.finished()) {
                std::thread::park_timeout(Duration::from_millis(2));
            }
        }
    }

    fn publish(&mut self) {
        if let Some((key, frame)) = self.hold {
            let same_item = self.current.map(|c| self.voices[c].key) == Some(key);
            if same_item && self.output.heard_frames() < self.hold_until {
                self.published.key.store(key, Ordering::Relaxed);
                self.published.frames.store(frame, Ordering::Relaxed);
                return;
            }
            self.hold = None;
        }
        if let Some(c) = self.current {
            let v = &self.voices[c];
            // Rendered but not yet audible: the output ring, the device's
            // own buffer and latency, speed/pitch and the DSP look-ahead.
            let ring = ((self.out_capacity - self.out.slots()) / CHANNELS) as f64;
            let device = self.output.unheard_frames() as f64;
            let buffered = ((ring + device + self.tempo.buffered_out() + self.dsp.latency() as f64)
                * self.tempo.speed()) as u64;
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

            if self.deferring && self.master.finished() {
                break; // the fade-out before a stop/skip/seek is complete
            }
            // Crossfade triggers, evaluated per frame so they are sample-exact.
            if self.tr.crossfade
                && self.voices[nx].armed
                && self.voices[nx].allow_crossfade
                && !self.voices[nx].started
                && let Some(total) = self.transition_end(c)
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
                    let lead = if self.tr.smart {
                        self.smart_point(nx, false).unwrap_or(0)
                    } else {
                        0
                    };
                    let v = &mut self.voices[nx];
                    v.started = true;
                    v.skip_left = lead;
                    v.env = Some(Envelope::new(self.tr.in_curve, true, remaining.max(1)));
                }
            }
            // Smart fade: the outgoing track ends at the start of its quiet tail.
            if self.tr.smart
                && self.voices[nx].started
                && self.voices[c].xfade_started
                && let Some(end) = self.transition_end(c)
                && self.voices[c].played >= end
            {
                let (key, rendered) = (self.voices[c].key, self.voices[c].rendered);
                self.previous = Some((key, self.voices[c].played));
                self.voices[c].disarm();
                self.note(RenderNote::Ended {
                    key,
                    rendered,
                    reason: EndReason::Finished,
                });
                self.current = Some(nx);
                continue;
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
                    self.note(RenderNote::Idle {
                        activations: self.activations,
                    });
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
