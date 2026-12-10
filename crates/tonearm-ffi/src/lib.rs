//! UniFFI bindings of the Rust core for the Android app.
//!
//! The Kotlin side owns one [`Core`] per process. Calls are synchronous and
//! may block on I/O (library queries, syncs, network sources): the app makes
//! them off the main thread. Player changes are announced through
//! [`CoreListener`], from a background thread.

use std::sync::{Arc, Mutex};
use tonearm_app::sources::SourceErrorKind;
use tonearm_app::{AppConfig, AppCore, Playback, PlayerCommand, PlayerOptions, Repeat};
use tonearm_core::model::{
    AlbumSort, LibraryFilter, Page, ProviderKind, SortOrder, Track, TrackSort,
};
use tonearm_core::{AlbumId, ArtistId, ProviderId, TrackId};
use tonearm_playback::output::{NullOutput, Output};

uniffi::setup_scaffolding!();

#[cfg(target_os = "android")]
mod android;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{reason}")]
    Failed { reason: String },
    #[error("wrong username or password")]
    Auth { reason: String },
    #[error("cannot reach the server: {reason}")]
    Unreachable { reason: String },
}

fn failed(e: impl std::fmt::Display) -> CoreError {
    CoreError::Failed {
        reason: e.to_string(),
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AlbumItem {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub year: Option<i32>,
    pub track_count: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ArtistItem {
    pub id: i64,
    pub name: String,
    pub album_count: u32,
    pub track_count: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct TrackItem {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub track_no: Option<u32>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct QueueEntry {
    pub uid: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub current: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct NowPlaying {
    pub has_item: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub buffering: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f64,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub index: Option<u32>,
    pub queue_length: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SourceKind {
    Navidrome,
    Jellyfin,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SourceItem {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub track_count: u64,
    pub last_sync: String,
}

/// Transport and queue commands.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum Command {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    Seek { position_ms: u64 },
    SetVolume { volume: f64 },
    SetShuffle { on: bool },
    SetRepeat { mode: RepeatMode },
    Jump { uid: String },
    Remove { uid: String },
    Start { index: u32, position_ms: u64 },
}

/// Receives player changes (called on a background thread).
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    fn on_player_changed(&self);
}

/// The app's core: library, sources and player.
#[derive(uniffi::Object)]
pub struct Core {
    app: Arc<AppCore>,
    listener: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core").finish_non_exhaustive()
    }
}

fn all_pages<T>(
    mut f: impl FnMut(Page) -> tonearm_library::Result<Vec<T>>,
) -> Result<Vec<T>, CoreError> {
    let mut out = Vec::new();
    loop {
        let v = f(Page::new(out.len() as u32, Page::MAX_LIMIT)).map_err(failed)?;
        let n = v.len();
        out.extend(v);
        if n < Page::MAX_LIMIT as usize {
            return Ok(out);
        }
    }
}

fn track_item(t: &Track) -> TrackItem {
    TrackItem {
        id: t.id.0,
        title: t.title.clone(),
        artist: t.artist_display.clone(),
        album: t.album_title.clone().unwrap_or_default(),
        duration_ms: t.duration_ms.unwrap_or(0),
        track_no: t.track_no,
    }
}

fn open_output() -> Box<dyn Output> {
    match tonearm_playback::output::CpalOutput::open_default() {
        Ok(o) => {
            tracing::info!(device = %o.device_name(), "audio output");
            Box::new(o)
        }
        Err(e) => {
            tracing::warn!(error = %e, "no audio output; playing silently");
            Box::new(NullOutput::new(48_000))
        }
    }
}

#[uniffi::export]
impl Core {
    /// Opens (or creates) the library in `data_dir` and starts the player.
    #[uniffi::constructor]
    pub fn new(data_dir: String) -> Result<Arc<Self>, CoreError> {
        #[cfg(target_os = "android")]
        android::init_logging();
        let app = AppCore::open(
            AppConfig {
                data_dir: data_dir.into(),
                player: PlayerOptions {
                    uid_prefix: "a".into(),
                    ..Default::default()
                },
            },
            open_output(),
        )
        .map_err(failed)?;
        Ok(Arc::new(Core {
            app: Arc::new(app),
            listener: Mutex::new(None),
        }))
    }

    /// Calls `listener` after every player state or queue change.
    pub fn set_listener(&self, listener: Arc<dyn CoreListener>) {
        let mut rx = tonearm_remote_subscribe(&self.app);
        let handle = std::thread::Builder::new()
            .name("tonearm-ffi-events".into())
            .spawn(move || {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match rx.blocking_recv() {
                        Ok(_) | Err(RecvError::Lagged(_)) => listener.on_player_changed(),
                        Err(RecvError::Closed) => return,
                    }
                }
            })
            .ok();
        *self.listener.lock().unwrap() = handle;
    }

    // ---- library ------------------------------------------------------------

    pub fn albums(&self) -> Result<Vec<AlbumItem>, CoreError> {
        let db = self.app.library();
        Ok(all_pages(|p| {
            db.albums(
                &LibraryFilter::default(),
                AlbumSort::Artist,
                SortOrder::Asc,
                p,
            )
        })?
        .into_iter()
        .map(|a| AlbumItem {
            id: a.id.0,
            title: a.title,
            artist: a.artist_display,
            year: a.year,
            track_count: a.track_count,
        })
        .collect())
    }

    pub fn artists(&self) -> Result<Vec<ArtistItem>, CoreError> {
        let db = self.app.library();
        Ok(
            all_pages(|p| db.artists(&LibraryFilter::default(), SortOrder::Asc, p))?
                .into_iter()
                .map(|a| ArtistItem {
                    id: a.id.0,
                    name: a.name,
                    album_count: a.album_count,
                    track_count: a.track_count,
                })
                .collect(),
        )
    }

    pub fn album_tracks(&self, album_id: i64) -> Result<Vec<TrackItem>, CoreError> {
        let d = self
            .app
            .library()
            .album(AlbumId(album_id))
            .map_err(failed)?;
        Ok(d.tracks.iter().map(track_item).collect())
    }

    pub fn artist_tracks(&self, artist_id: i64) -> Result<Vec<TrackItem>, CoreError> {
        let db = self.app.library();
        Ok(all_pages(|p| db.artist_tracks(ArtistId(artist_id), p))?
            .iter()
            .map(track_item)
            .collect())
    }

    pub fn all_tracks(&self) -> Result<Vec<TrackItem>, CoreError> {
        let db = self.app.library();
        Ok(all_pages(|p| {
            db.tracks(
                &LibraryFilter::default(),
                TrackSort::Title,
                SortOrder::Asc,
                p,
            )
        })?
        .iter()
        .map(track_item)
        .collect())
    }

    pub fn search(&self, query: String) -> Result<Vec<TrackItem>, CoreError> {
        let r = self
            .app
            .library()
            .search(&query, &LibraryFilter::default(), 200)
            .map_err(failed)?;
        Ok(r.tracks.iter().map(track_item).collect())
    }

    // ---- playback -----------------------------------------------------------

    /// Replaces the queue with `track_ids` and plays from `start`.
    pub fn play_tracks(&self, track_ids: Vec<i64>, start: u32) -> Result<(), CoreError> {
        let tracks = self.tracks(&track_ids)?;
        self.app
            .play_tracks(&tracks, start as usize)
            .map_err(failed)
    }

    /// Adds tracks after the current one (`next`) or at the end.
    pub fn enqueue(&self, track_ids: Vec<i64>, next: bool) -> Result<(), CoreError> {
        let tracks = self.tracks(&track_ids)?;
        self.app.enqueue(&tracks, next).map_err(failed)
    }

    pub fn command(&self, command: Command) -> Result<(), CoreError> {
        let repeat = |m| match m {
            RepeatMode::Off => Repeat::Off,
            RepeatMode::All => Repeat::All,
            RepeatMode::One => Repeat::One,
        };
        let c = match command {
            Command::Play => PlayerCommand::Play,
            Command::Pause => PlayerCommand::Pause,
            Command::Toggle => PlayerCommand::Toggle,
            Command::Stop => PlayerCommand::Stop,
            Command::Next => PlayerCommand::Next,
            Command::Previous => PlayerCommand::Previous,
            Command::Seek { position_ms } => PlayerCommand::Seek {
                position_ms: Some(position_ms),
                delta_ms: None,
            },
            Command::SetVolume { volume } => PlayerCommand::SetVolume {
                volume: Some(volume),
                delta: None,
            },
            Command::SetShuffle { on } => PlayerCommand::SetShuffle(on),
            Command::SetRepeat { mode } => PlayerCommand::SetRepeat(repeat(mode)),
            Command::Jump { uid } => PlayerCommand::Jump { uid },
            Command::Remove { uid } => PlayerCommand::QueueRemove {
                uids: vec![uid],
                if_version: None,
            },
            Command::Start { index, position_ms } => PlayerCommand::Start {
                index: index as usize,
                position_ms,
            },
        };
        self.app
            .player()
            .command(c)
            .map(|_| ())
            .map_err(|e| failed(e.message))
    }

    pub fn now_playing(&self) -> NowPlaying {
        let s = self.app.player().snapshot();
        let item = s.current.as_ref().map(|c| &c.item);
        NowPlaying {
            has_item: item.is_some(),
            title: item.map(|i| i.meta.title.clone()).unwrap_or_default(),
            artist: item.and_then(|i| i.meta.artist.clone()).unwrap_or_default(),
            album: item.and_then(|i| i.meta.album.clone()).unwrap_or_default(),
            playing: matches!(s.playback, Playback::Playing | Playback::Buffering),
            buffering: s.playback == Playback::Buffering,
            position_ms: self.app.player().position_ms(),
            duration_ms: item.and_then(|i| i.meta.duration_ms).unwrap_or(0),
            volume: s.volume,
            shuffle: s.shuffle,
            repeat: match s.repeat {
                Repeat::Off => RepeatMode::Off,
                Repeat::All => RepeatMode::All,
                Repeat::One => RepeatMode::One,
            },
            index: s.current.as_ref().map(|c| c.index as u32),
            queue_length: s.queue.length as u32,
        }
    }

    pub fn queue(&self) -> Vec<QueueEntry> {
        let cur = self.app.player().snapshot().current.map(|c| c.index);
        self.app
            .player()
            .queue_items()
            .into_iter()
            .enumerate()
            .map(|(i, q)| QueueEntry {
                uid: q.uid,
                title: q.meta.title,
                artist: q.meta.artist.unwrap_or_default(),
                duration_ms: q.meta.duration_ms.unwrap_or(0),
                current: Some(i) == cur,
            })
            .collect()
    }

    // ---- sources ------------------------------------------------------------

    pub fn sources(&self) -> Result<Vec<SourceItem>, CoreError> {
        let db = self.app.library();
        Ok(self
            .app
            .sources()
            .map_err(failed)?
            .into_iter()
            .filter(|p| matches!(p.kind, ProviderKind::Subsonic | ProviderKind::Jellyfin))
            .map(|p| {
                let filter = LibraryFilter {
                    providers: vec![p.id],
                    ..Default::default()
                };
                let state = db.sync_state(p.id).ok();
                SourceItem {
                    id: p.id.0,
                    name: p.name.clone(),
                    kind: match p.kind {
                        ProviderKind::Subsonic => "Navidrome".into(),
                        _ => "Jellyfin".into(),
                    },
                    track_count: db.track_count(&filter).unwrap_or(0),
                    last_sync: state
                        .and_then(|s| s.last_message)
                        .unwrap_or_else(|| "not synced yet".into()),
                }
            })
            .collect())
    }

    /// Tests and saves a server; returns a description of it.
    pub fn add_source(
        &self,
        kind: SourceKind,
        name: String,
        url: String,
        username: String,
        password: String,
    ) -> Result<String, CoreError> {
        let (k, cfg) = match kind {
            SourceKind::Navidrome => (
                ProviderKind::Subsonic,
                serde_json::json!({"base_url": url, "username": username}),
            ),
            SourceKind::Jellyfin => (
                ProviderKind::Jellyfin,
                serde_json::json!({"base_url": url, "username": username}),
            ),
        };
        let name = if name.trim().is_empty() {
            url.clone()
        } else {
            name
        };
        self.app
            .add_source(k, &name, cfg, Some(&password))
            .map(|(_, about)| about)
            .map_err(|e| match e.kind {
                SourceErrorKind::Auth => CoreError::Auth { reason: e.message },
                SourceErrorKind::Unreachable => CoreError::Unreachable { reason: e.message },
                _ => CoreError::Failed { reason: e.message },
            })
    }

    pub fn remove_source(&self, id: i64) -> Result<(), CoreError> {
        self.app.remove_source(ProviderId(id)).map_err(failed)
    }

    /// Syncs every source (blocking). Returns a one-line summary per source.
    pub fn sync_all(&self) -> Vec<String> {
        self.app
            .sync_all(false, &Default::default(), &mut |_| {})
            .into_iter()
            .map(|(p, r)| match r {
                Ok(rep) => format!("{}: {}", p.name, rep.summary()),
                Err(e) => format!("{}: {e}", p.name),
            })
            .collect()
    }

    /// Saves the queue position and stops playback threads.
    pub fn shutdown(&self) {
        self.app.shutdown();
    }
}

impl Core {
    fn tracks(&self, ids: &[i64]) -> Result<Vec<Track>, CoreError> {
        ids.iter()
            .map(|id| self.app.library().get_track(TrackId(*id)).map_err(failed))
            .collect()
    }
}

/// The player's change stream (state and queue events).
fn tonearm_remote_subscribe(
    app: &AppCore,
) -> tokio::sync::broadcast::Receiver<tonearm_remote::backend::BackendEvent> {
    tonearm_remote::backend::PlayerBackend::subscribe(app.player().as_ref())
}
