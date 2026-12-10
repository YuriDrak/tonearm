//! Media sources (ARCHITECTURE.md §9, spec A01).
//!
//! * [`local`]: folders on this device.
//! * Music servers: [`subsonic`] (Subsonic, OpenSubsonic, Navidrome, gonic…),
//!   [`jellyfin`] (Jellyfin, Emby), [`plex`], [`audiobookshelf`], [`kodi`].
//! * Shared pieces: [`http`] (requests, seekable range reader) and [`sync`]
//!   (report, progress, batched ingest with removal of vanished items).
//!
//! Every sync is a synchronous, cancellable job that the app runs on a
//! worker thread.

pub mod audiobookshelf;
pub mod http;
pub mod jellyfin;
pub mod kodi;
pub mod local;
pub mod plex;
#[cfg(feature = "smb")]
pub mod smb;
pub mod subsonic;
pub mod sync;
pub mod webdav;

/// Shared cancellation flag for long-running source jobs.
pub type CancelFlag = std::sync::atomic::AtomicBool;
