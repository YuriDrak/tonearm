//! Media sources (ARCHITECTURE.md §9).
//!
//! Slice 2 provides the local filesystem source. The async `Source` trait for
//! network providers is introduced with them in slice 7; the local scan is a
//! synchronous, cancellable job that the app runs on a blocking thread.

pub mod local;

/// Shared cancellation flag for long-running source jobs.
pub type CancelFlag = std::sync::atomic::AtomicBool;
