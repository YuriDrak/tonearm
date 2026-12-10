//! Audio processing for tonearm (spec A16, ARCHITECTURE.md §7.4).
//!
//! * [`chain`] — the fixed-rate chain (preamp → EQ → bass/tone → dynamics →
//!   spatial → volume boost → true-peak limiter), its lock-free parameter
//!   path and gapless profile switching.
//! * [`replaygain`] — per-track gain resolution (applied per voice by the engine).
//! * [`silence`], [`stretch`] — the variable-rate stages (skip silence, speed/pitch).
//! * [`smartfade`] — envelope analysis for smart crossfades.
//! * [`output_format`] — device rate/format choice, resampler quality, dither.
//! * [`autoeq`] — AutoEQ ParametricEQ/GraphicEQ import.
//! * [`eq::response_curve`] — the EQ response for UIs (pure).
//!
//! Real-time rules: after construction, `process`/`push`/`pull` do not
//! allocate, lock, log or do I/O. Processing is `f32` with `f64` filter
//! state, any channel count up to [`MAX_CHANNELS`], any sample rate.

pub mod autoeq;
pub mod biquad;
pub mod chain;
pub mod config;
pub mod dynamics;
pub mod eq;
pub mod limiter;
pub mod output_format;
pub mod replaygain;
pub mod silence;
pub mod smartfade;
pub mod spatial;
pub mod stretch;
pub mod util;

/// Most channels processed (extra channels pass through untouched).
pub const MAX_CHANNELS: usize = 8;

pub use chain::{Chain, DspControl, Plan, Processor, Stage, chain};
pub use config::DspConfig;
pub use eq::response_curve;
