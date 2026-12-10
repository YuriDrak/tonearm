//! Playback engine (ARCHITECTURE.md §7).
//!
//! ```text
//! MediaOpener ─▶ decoder thread ×2 ─▶ chunk pool ─▶ render thread ─▶ output ring ─▶ device callback
//!  (bytes)        (decode, resample,     (pre-buffer)  (splice, crossfade,  (~150 ms)     (volume ramp)
//!                  seek)                               fades; no alloc)
//! ```
//!
//! The [`Engine`] API is driven by the app; queue policy stays outside.

pub mod curves;
pub mod decode;
mod engine;
pub mod output;
mod pool;
mod render;
mod worker;

pub use curves::{Curve, Transitions};
pub use engine::{Engine, EngineConfig, EngineError, Event, PlayItem, PlayState, Stats};
pub use render::EndReason;
/// Re-exported so openers can implement `MediaSource` without a direct dependency.
pub use symphonia;
/// Re-exported so the app needs no direct dependency for profiles.
pub use tonearm_dsp;

/// The engine always renders interleaved stereo.
pub const CHANNELS: usize = 2;

/// Opens media by locator. Local files use [`FileOpener`]; providers add their own.
pub trait MediaOpener: Send + Sync + 'static {
    fn open(&self, locator: &str) -> std::io::Result<Box<dyn symphonia::core::io::MediaSource>>;
}

/// Opens local filesystem paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct FileOpener;

impl MediaOpener for FileOpener {
    fn open(&self, locator: &str) -> std::io::Result<Box<dyn symphonia::core::io::MediaSource>> {
        Ok(Box::new(std::fs::File::open(locator)?))
    }
}
