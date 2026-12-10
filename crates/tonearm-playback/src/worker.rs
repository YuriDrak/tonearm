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
    pub published: Arc<Published>,
    /// Wakes the render thread when data arrives for a starved voice.
    pub render: std::thread::Thread,
}

struct Active {
    generation: u32,
    decoder: Option<Decoder>,
    /// End marker still to be delivered (with error flag).
    pending_eos: Option<bool>,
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

    fn open(&self, generation: u32, locator: &str, ext: Option<&str>, start_ms: u64) -> Active {
        let result = self
            .opener
            .open(locator)
            .map_err(|e| e.to_string())
            .and_then(|src| Decoder::open(src, ext, self.rate).map_err(|e| e.to_string()))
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
                }
            }
        }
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
                chunk.eos = true;
                let _ = self.io.filled.push(chunk);
                self.render.unpark();
                false
            }
            Ok(n) => {
                debug_assert!(n * CHANNELS <= chunk.data.len());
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
