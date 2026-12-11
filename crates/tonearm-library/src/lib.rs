//! Library database for tonearm (ARCHITECTURE.md §6).
//!
//! * [`Database`] owns one writer connection and a small pool of read-only
//!   connections over the same SQLite file (WAL mode), so long writes such as a
//!   sync never block UI reads.
//! * The schema is created and upgraded by [`migrate`]; versions are tracked in
//!   SQLite's `user_version`.
//! * Repository methods are grouped by entity in the submodules and exposed as
//!   inherent methods of [`Database`].
//!
//! All APIs are synchronous. The app layer calls them from a blocking pool,
//! never from the UI thread or the audio threads.

mod browse;
mod db;
mod dsp;
mod error;
pub mod migrate;
mod playlists;
mod providers;
mod queue;
mod search;
mod settings;
mod sql;
pub mod tags;
mod tracks;
mod user;

pub use browse::{AlbumArtInfo, AlbumDetail};
pub use db::Database;
pub use dsp::{DspProfile, OutputDsp};
pub use error::{LibraryError, Result};
pub use playlists::{EntryInput, Playlist, PlaylistEntry};
pub use queue::{QueueSummary, StoredQueue};
pub use search::SearchResults;
pub use tracks::{Equivalent, Fingerprint, SyncState, UpsertOutcome};
