//! Decoder worker: one thread per slot. Opens media, seeks, decodes into
//! pooled chunks ahead of the render thread (the pre-buffer), and marks the
//! end of the stream. Runs at normal priority and may allocate freely.

use crate::decode::Decoder;
use crate::pool::DecoderSide;
use crate::render::Published;
use crate::{CHANNELS, MediaOpener};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;
use tonearm_dsp::smartfade::{Envelope, MAX_LEAD_S};

#[derive(Debug)]
pub(crate) enum WorkerCmd {
    Load {
        generation: u32,
        locator: String,
        extension: Option<String>,
        start_ms: u64,
    },
    /// Stop producing (the slot is no longer needed).
    Idle,
    Shutdown,
}

#[derive(Debug)]
pub(crate) enum WorkerEvent {
    Opened {
        slot: usize,
        generation: u32,
        duration_ms: Option<u64>,
    },
    Failed {
        slot: usize,
        generation: u32,
        message: String,
    },
}

pub(crate) struct Worker {
    pub slot: usize,
    pub io: DecoderSide,
    pub cmds: Receiver<WorkerCmd>,
    pub events: Sender<WorkerEvent>,
    pub opener: Arc<dyn MediaOpener>,
    pub rate: u32,
    pub quality: tonearm_dsp::output_format::ResamplerQuality,
    pub published: Arc<Published>,
    /// Wakes the render thread when data arrives for a starved voice.
    pub render: std::thread::Thread,
}

struct Active {
    generation: u32,
    decoder: Option<Decoder>,
    /// End marker still to be delivered (with error flag).
    pending_eos: Option<bool>,
    /// Smart-fade analysis of what is decoded (ahead of playback).
    envelope: Envelope,
    /// Track frame of the first decoded frame.
    start_frame: u64,
    lead_published: bool,
}

impl Worker {
    pub fn run(mut self) {
        let mut active: Option<Active> = None;
        loop {
            let busy = active.is_some();
            let cmd = if busy {
                match self.cmds.try_recv() {
                    Ok(c) => Some(c),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            } else {
                match self.cmds.recv_timeout(Duration::from_millis(100)) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            match cmd {
                Some(WorkerCmd::Shutdown) => return,
                Some(WorkerCmd::Idle) => active = None,
                Some(WorkerCmd::Load {
                    generation,
                    locator,
                    extension,
                    start_ms,
                }) => {
                    active = Some(self.open(generation, &locator, extension.as_deref(), start_ms));
                }
                None => {}
            }
            if let Some(a) = &mut active
                && !self.produce(a)
            {
                active = None;
            }
        }
    }

    /// Smart fades: decodes the whole (local) track on a background thread so
    /// its lead-in and quiet tail are known long before the transition.
    /// Remote streams rely on the analysis done while decoding for playback.
    fn analyse(&self, generation: u32, locator: &str, ext: Option<&str>) {
        if !self.published.smart.load(Ordering::Relaxed) || locator.contains("://") {
            return;
        }
        let (opener, published) = (self.opener.clone(), self.published.clone());
        let (locator, ext) = (locator.to_owned(), ext.map(str::to_owned));
        let (slot, rate) = (self.slot, self.rate);
        let current =
            move || published.load_gens[slot].load(Ordering::Relaxed) == u64::from(generation);
        let published = self.published.clone();
        let spawn = std::thread::Builder::new()
            .name(format!("tonearm-analyse-{slot}"))
            .spawn(move || {
                let Ok(src) = opener.open(&locator) else {
                    return;
                };
                let Ok(mut d) = Decoder::open_with_quality(
                    src,
                    ext.as_deref(),
                    rate,
                    tonearm_dsp::output_format::ResamplerQuality::Low,
                ) else {
                    return;
                };
                let mut env = Envelope::new(rate, true);
                let mut buf = vec![0f32; 4096 * CHANNELS];
                loop {
                    if !current() {
                        return;
                    }
                    match d.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => env.push(&buf[..n * CHANNELS], CHANNELS),
                        Err(_) => return,
                    }
                }
                let g = u64::from(generation);
                published.leads[slot].store(env.lead().unwrap_or(0), Ordering::Release);
                published.lead_gens[slot].store(g, Ordering::Release);
                published.tails[slot]
                    .store(env.tail_start().unwrap_or(u64::MAX), Ordering::Release);
                published.tail_gens[slot].store(g, Ordering::Release);
            });
        if let Err(e) = spawn {
            tracing::warn!(error = %e, "cannot start track analysis");
        }
    }

    fn open(&self, generation: u32, locator: &str, ext: Option<&str>, start_ms: u64) -> Active {
        self.published.load_gens[self.slot].store(u64::from(generation), Ordering::Relaxed);
        self.analyse(generation, locator, ext);
        let result = self
            .opener
            .open(locator)
            .map_err(|e| e.to_string())
            .and_then(|src| {
                Decoder::open_with_quality(src, ext, self.rate, self.quality)
                    .map_err(|e| e.to_string())
            })
            .and_then(|mut d| {
                if start_ms > 0 {
                    d.seek_ms(start_ms).map_err(|e| e.to_string())?;
                }
                Ok(d)
            });
        match result {
            Ok(d) => {
                let total = d.total_out_frames().unwrap_or(u64::MAX);
                self.published.totals[self.slot].store(total, Ordering::Release);
                self.published.total_gens[self.slot]
                    .store(u64::from(generation), Ordering::Release);
                let _ = self.events.send(WorkerEvent::Opened {
                    slot: self.slot,
                    generation,
                    duration_ms: d.duration_ms(),
                });
                Active {
                    generation,
                    decoder: Some(d),
                    pending_eos: None,
                    envelope: Envelope::new(self.rate, start_ms == 0),
                    start_frame: start_ms * u64::from(self.rate) / 1000,
                    lead_published: start_ms > 0,
                }
            }
            Err(message) => {
                tracing::warn!(slot = self.slot, %message, "cannot open media");
                let _ = self.events.send(WorkerEvent::Failed {
                    slot: self.slot,
                    generation,
                    message,
                });
                Active {
                    generation,
                    decoder: None,
                    pending_eos: Some(true),
                    envelope: Envelope::new(self.rate, false),
                    start_frame: 0,
                    lead_published: true,
                }
            }
        }
    }

    /// Publishes the first audible frame once known (or once it is clear the
    /// track does not start with silence).
    fn publish_lead(&self, a: &mut Active, at_end: bool) {
        if a.lead_published {
            return;
        }
        let max = (MAX_LEAD_S * self.rate as f32) as u64;
        let lead = match a.envelope.lead() {
            Some(l) => l,
            None if at_end || a.envelope.frames() > max => 0,
            None if a.envelope.frames() > 0 && a.envelope.lead_known() => 0,
            None => return,
        };
        a.lead_published = true;
        self.published.leads[self.slot].store(lead, Ordering::Release);
        self.published.lead_gens[self.slot].store(u64::from(a.generation), Ordering::Release);
    }

    /// Fills chunks while the pool has free ones. Returns false when finished.
    fn produce(&mut self, a: &mut Active) -> bool {
        let Ok(mut chunk) = self.io.empty.pop() else {
            std::thread::sleep(Duration::from_millis(3));
            return true;
        };
        chunk.generation = a.generation;
        chunk.eos = false;
        chunk.error = false;
        chunk.frames = 0;
        if let Some(error) = a.pending_eos {
            chunk.eos = true;
            chunk.error = error;
            let _ = self.io.filled.push(chunk);
            self.render.unpark();
            return false;
        }
        let dec = a
            .decoder
            .as_mut()
            .expect("decoder present unless pending_eos");
        match dec.read(&mut chunk.data[..]) {
            Ok(0) => {
                // The whole track has been analysed: publish where its quiet tail starts.
                let tail = a
                    .envelope
                    .tail_start()
                    .map_or(u64::MAX, |t| t + a.start_frame);
                self.published.tails[self.slot].store(tail, Ordering::Release);
                self.published.tail_gens[self.slot]
                    .store(u64::from(a.generation), Ordering::Release);
                self.publish_lead(a, true);
                chunk.eos = true;
                let _ = self.io.filled.push(chunk);
                self.render.unpark();
                false
            }
            Ok(n) => {
                debug_assert!(n * CHANNELS <= chunk.data.len());
                a.envelope.push(&chunk.data[..n * CHANNELS], CHANNELS);
                self.publish_lead(a, false);
                chunk.frames = n;
                let _ = self.io.filled.push(chunk);
                self.render.unpark();
                true
            }
            Err(e) => {
                let _ = self.events.send(WorkerEvent::Failed {
                    slot: self.slot,
                    generation: a.generation,
                    message: e.to_string(),
                });
                chunk.eos = true;
                chunk.error = true;
                let _ = self.io.filled.push(chunk);
                self.render.unpark();
                false
            }
        }
    }
}
