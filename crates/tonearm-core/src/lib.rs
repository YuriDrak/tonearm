//! Domain model shared by every tonearm crate.
//!
//! This crate performs no I/O and has no async runtime dependency
//! (ARCHITECTURE.md §4.1). Entities here are plain data; persistence lives in
//! `tonearm-library`.

pub mod error;
pub mod ids;
pub mod model;
pub mod settings;
pub mod text;

pub use error::CoreError;
pub use ids::*;

/// Milliseconds since the Unix epoch (UTC). All persisted timestamps use this unit.
pub type TimestampMs = i64;
