//! Preallocated chunk pool between a decoder thread and the render thread.
//!
//! Each slot has two wait-free SPSC rings: `filled` (decoder → render) and
//! `empty` (render → decoder). Chunks are allocated once at engine start and
//! then only moved, so the render thread never allocates or frees memory.

use crate::CHANNELS;
use rtrb::{Consumer, Producer, RingBuffer};

pub(crate) const CHUNK_FRAMES: usize = 1024;

#[derive(Debug)]
pub(crate) struct Chunk {
    /// Generation of the load/seek that produced this chunk; stale chunks are dropped.
    pub generation: u32,
    pub frames: usize,
    /// End-of-stream marker (carries no audio).
    pub eos: bool,
    /// The stream ended because of an error.
    pub error: bool,
    pub data: Box<[f32]>,
}

#[derive(Debug)]
pub(crate) struct DecoderSide {
    pub filled: Producer<Box<Chunk>>,
    pub empty: Consumer<Box<Chunk>>,
}

#[derive(Debug)]
pub(crate) struct RenderSide {
    pub filled: Consumer<Box<Chunk>>,
    pub empty: Producer<Box<Chunk>>,
}

impl RenderSide {
    /// Returns a chunk to the pool. Cannot fail: the pool has room for every chunk.
    #[inline]
    pub fn recycle(&mut self, c: Box<Chunk>) {
        if self.empty.push(c).is_err() {
            debug_assert!(false, "chunk pool overflow");
        }
    }
}

pub(crate) fn slot(chunks: usize) -> (DecoderSide, RenderSide) {
    let (filled_tx, filled_rx) = RingBuffer::new(chunks);
    let (mut empty_tx, empty_rx) = RingBuffer::new(chunks);
    for _ in 0..chunks {
        let c = Box::new(Chunk {
            generation: 0,
            frames: 0,
            eos: false,
            error: false,
            data: vec![0.0; CHUNK_FRAMES * CHANNELS].into_boxed_slice(),
        });
        empty_tx.push(c).expect("capacity equals chunk count");
    }
    (
        DecoderSide {
            filled: filled_tx,
            empty: empty_rx,
        },
        RenderSide {
            filled: filled_rx,
            empty: empty_tx,
        },
    )
}
