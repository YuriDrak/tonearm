//! UniFFI bindings of the Rust core for the Android app.
//!
//! The Kotlin side owns one [`Core`] per process. Calls are synchronous and
//! may block on I/O (library queries, syncs, network sources): the app makes
//! them off the main thread. Player changes are announced through
//! [`CoreListener`], from a background thread.

use std::sync::{Arc, Mutex};
use tonearm_app::remote::{RemoteConfig, RemoteControl, RemoteService};
use tonearm_app::sources::SourceErrorKind;
use tonearm_app::{AppConfig, AppCore, Playback, PlayerCommand, PlayerOptions, Repeat};
use tonearm_app::{InsertAt, NamedPosition, PlayerState};
use tonearm_core::model::{
    AlbumSort, LibraryFilter, Page, ProviderKind, SortOrder, Track, TrackSort,
};
use tonearm_core::{AlbumId, ArtistId, ProviderId, TrackId};
use tonearm_playback::output::{NullOutput, Output};

uniffi::setup_scaffolding!();

#[cfg(target_os = "android")]
mod android;

pub mod dsp;
pub mod library;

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
    pub duration_ms: u64,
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
    pub album_id: Option<i64>,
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
    /// Stream quality: 0 = the original files, otherwise MP3 at this
    /// bitrate (kbps), transcoded by the server.
    pub stream_kbps: u32,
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
    Seek {
        position_ms: u64,
    },
    SetVolume {
        volume: f64,
    },
    SetShuffle {
        on: bool,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    Jump {
        uid: String,
    },
    Remove {
        uid: String,
    },
    Start {
        index: u32,
        position_ms: u64,
    },
    /// Moves a queue item to `to` (index in the queue after the move).
    Move {
        uid: String,
        to: u32,
    },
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
    callback: Mutex<Option<Arc<dyn CoreListener>>>,
    remote: Mutex<Option<Arc<RemoteService>>>,
    /// The other device being controlled; `None` = this device.
    target: Mutex<Option<Arc<RemoteControl>>>,
    /// The last command the controlled device refused, until the UI reads it.
    remote_error: Arc<Mutex<Option<String>>>,
}

/// This device as seen by others.
#[derive(Debug, Clone, uniffi::Record)]
pub struct RemoteInfo {
    pub id: String,
    pub name: String,
    pub port: u16,
}

/// A device in the device list.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DeviceItem {
    /// Empty for devices seen on the LAN that did not announce an id.
    pub id: String,
    pub name: String,
    pub kind: String,
    pub online: bool,
    pub paired: bool,
    pub is_hub: bool,
    pub address: String,
    /// "Playing: …" / "Paused: …" when the hub shares its state.
    pub detail: String,
    /// Listed at the hub; `remove_from_hub` applies.
    pub in_hub: bool,
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core").finish_non_exhaustive()
    }
}

pub(crate) fn all_pages<T>(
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

pub(crate) fn track_item(t: &Track) -> TrackItem {
    TrackItem {
        id: t.id.0,
        title: t.title.clone(),
        artist: t.artist_display.clone(),
        album: t.album_title.clone().unwrap_or_default(),
        album_id: t.album_id.map(|a| a.0),
        duration_ms: t.duration_ms.unwrap_or(0),
        track_no: t.track_no,
    }
}

fn open_output(data_dir: &str) -> Box<dyn Output> {
    let format = tonearm_app::stored_output_format(std::path::Path::new(data_dir));
    match tonearm_playback::output::CpalOutput::open_with(&format) {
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
        let output = open_output(&data_dir);
        Self::open_with(data_dir, output)
    }

    /// Saves the queue position and stops playback and remote control.
    pub fn shutdown(&self) {
        self.set_target(None);
        if let Some(r) = self.remote.lock().unwrap().take()
            && let Ok(r) = Arc::try_unwrap(r)
        {
            r.shutdown();
        }
        self.app.shutdown();
    }
}

impl Core {
    /// A core on a given output (tests use a silent one).
    pub fn open_with(data_dir: String, output: Box<dyn Output>) -> Result<Arc<Self>, CoreError> {
        let app = AppCore::open(
            AppConfig {
                data_dir: data_dir.into(),
                player: PlayerOptions {
                    uid_prefix: "a".into(),
                    ..Default::default()
                },
            },
            output,
        )
        .map_err(failed)?;
        Ok(Arc::new(Core {
            app: Arc::new(app),
            listener: Mutex::new(None),
            callback: Mutex::new(None),
            remote: Mutex::new(None),
            target: Mutex::new(None),
            remote_error: Arc::default(),
        }))
    }

    /// The app core (tests and Rust callers).
    pub fn app(&self) -> &Arc<AppCore> {
        &self.app
    }

    /// Starts remote control with explicit settings (tests disable LAN discovery).
    pub fn start_remote_with(&self, cfg: RemoteConfig) -> Result<RemoteInfo, CoreError> {
        if let Some(info) = self.remote_info() {
            return Ok(info);
        }
        let r = RemoteService::start(self.app.player().clone(), self.app.data_dir(), Some(cfg))
            .map_err(failed)?;
        *self.remote.lock().unwrap() = Some(Arc::new(r));
        self.remote_info()
            .ok_or_else(|| failed("remote control did not start"))
    }
}

#[uniffi::export]
impl Core {
    /// Calls `listener` after every player state or queue change.
    pub fn set_listener(&self, listener: Arc<dyn CoreListener>) {
        *self.callback.lock().unwrap() = Some(listener.clone());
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
        .map(library::album_item)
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
        match self.target() {
            None => self
                .app
                .play_tracks(&tracks, start as usize)
                .map_err(failed),
            // Large lists go in chunks (PROTOCOL.md §9, queue.replace).
            Some(t) => {
                let items = self.app.items_for(&tracks).map_err(failed)?;
                t.load(items, start as usize, 0, true)
                    .map_err(|e| failed(format!("{}: {}", t.name(), remote_message(&e))))
            }
        }
    }

    /// Adds tracks after the current one (`next`) or at the end.
    pub fn enqueue(&self, track_ids: Vec<i64>, next: bool) -> Result<(), CoreError> {
        let tracks = self.tracks(&track_ids)?;
        match self.target() {
            None => self.app.enqueue(&tracks, next).map_err(failed),
            Some(t) => {
                let items = self.app.items_for(&tracks).map_err(failed)?;
                let at = InsertAt::Named(if next {
                    NamedPosition::Next
                } else {
                    NamedPosition::End
                });
                t.command(PlayerCommand::QueueInsert {
                    at,
                    items,
                    if_version: None,
                })
                .map(|_| ())
                .map_err(failed)
            }
        }
    }

    /// A command for the device the UI controls: this one, or the device
    /// picked with `control_device`. Remote commands are queued in order and
    /// never block (the UI calls this on the main thread).
    pub fn command(&self, command: Command) -> Result<(), CoreError> {
        match self.target() {
            None => self.local_command(command),
            Some(t) => {
                // A refusal (e.g. nothing playable in that device's queue) is
                // kept for the UI, which shows it (`take_remote_error`).
                let (slot, cb, name) = (
                    self.remote_error.clone(),
                    self.callback.lock().unwrap().clone(),
                    t.name(),
                );
                t.send(
                    player_command(command),
                    Some(Box::new(move |r| {
                        if let Err(e) = r {
                            *slot.lock().unwrap() = Some(format!("{name}: {}", remote_message(&e)));
                            if let Some(cb) = cb {
                                cb.on_player_changed();
                            }
                        }
                    })),
                );
                Ok(())
            }
        }
    }

    /// The last command the controlled device refused, once (then `None`).
    pub fn take_remote_error(&self) -> Option<String> {
        self.remote_error.lock().unwrap().take()
    }

    /// A command for **this device's own player**, whatever the UI controls.
    /// The media session, audio focus and "becoming noisy" use this: a phone
    /// call must pause the phone, never the computer it is controlling.
    pub fn local_command(&self, command: Command) -> Result<(), CoreError> {
        self.app
            .player()
            .command(player_command(command))
            .map(|_| ())
            .map_err(|e| failed(e.message))
    }

    /// This device's own playback (see `local_command`).
    pub fn local_now_playing(&self) -> NowPlaying {
        now_playing_of(
            &self.app.player().snapshot(),
            self.app.player().position_ms(),
        )
    }

    /// This device's own queue (see `local_command`).
    pub fn local_queue(&self) -> Vec<QueueEntry> {
        queue_entries(
            self.app.player().snapshot().current.map(|c| c.index),
            self.app.player().queue_items(),
        )
    }

    /// Playback of the device the UI controls (this one by default).
    pub fn now_playing(&self) -> NowPlaying {
        match self.target() {
            Some(t) => now_playing_of(&t.state().unwrap_or_default(), t.position_ms()),
            None => now_playing_of(
                &self.app.player().snapshot(),
                self.app.player().position_ms(),
            ),
        }
    }

    /// Queue of the device the UI controls: it belongs to that device.
    pub fn queue(&self) -> Vec<QueueEntry> {
        match self.target() {
            Some(t) => queue_entries(
                t.state().and_then(|s| s.current.map(|c| c.index)),
                t.queue(),
            ),
            None => self.local_queue(),
        }
    }

    // ---- artwork ------------------------------------------------------------

    /// Path of the album's cover scaled to `size` px (JPEG), if it has one.
    /// Blocking (disk or network).
    pub fn album_art(&self, album_id: i64, size: u32) -> Option<String> {
        self.app
            .album_art(AlbumId(album_id), size)
            .map(|p| p.to_string_lossy().into_owned())
    }

    /// Looks again for covers that were not found (e.g. once image files
    /// became readable).
    pub fn retry_missing_art(&self) {
        self.app.retry_missing_art();
    }

    /// Cover of what this device itself is playing (media session).
    pub fn local_art(&self, size: u32) -> Option<String> {
        self.app
            .current_art(size)
            .map(|p| p.to_string_lossy().into_owned())
    }

    /// Cover of what is playing on the controlled device (this one by default).
    pub fn current_art(&self, size: u32) -> Option<String> {
        let path = match self.target() {
            Some(t) => {
                let item = t.state()?.current?.item;
                self.app.media_art(&item.media, size)
            }
            None => self.app.current_art(size),
        };
        path.map(|p| p.to_string_lossy().into_owned())
    }

    // ---- remote control -------------------------------------------------------

    /// Starts serving this device to others (and the hub uplink if paired with
    /// one). `device_name` is what other devices show. Idempotent.
    pub fn start_remote(&self, device_name: String) -> Result<RemoteInfo, CoreError> {
        let mut cfg: RemoteConfig = std::fs::read(self.app.data_dir().join("remote.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        cfg.name = device_name;
        cfg.kind = tonearm_remote::model::DeviceKind::Phone;
        self.start_remote_with(cfg)
    }

    pub fn remote_info(&self) -> Option<RemoteInfo> {
        self.remote().map(|r| RemoteInfo {
            id: r.device_id().to_string(),
            name: r.name(),
            port: r.port(),
        })
    }

    /// Lets another device pair with this one for two minutes; returns the code.
    pub fn allow_pairing(&self) -> Result<String, CoreError> {
        Ok(self.remote_or_err()?.open_pairing())
    }

    /// Pairs with the hub or device at `address` (`host:port`) using its code.
    pub fn pair_device(&self, address: String, code: String) -> Result<DeviceItem, CoreError> {
        let d = self
            .remote_or_err()?
            .pair(address.trim(), code.trim())
            .map_err(failed)?;
        Ok(device_item(d))
    }

    pub fn devices(&self) -> Vec<DeviceItem> {
        self.remote()
            .map(|r| r.devices().into_iter().map(device_item).collect())
            .unwrap_or_default()
    }

    pub fn hub_status(&self) -> String {
        let Some(r) = self.remote() else {
            return "remote control is off".into();
        };
        match (r.config().hub, r.hub_status()) {
            (None, _) => "not paired with a hub".into(),
            (Some(a), Some(tonearm_remote::hub::UplinkStatus::Online)) => format!("online ({a})"),
            (Some(a), Some(tonearm_remote::hub::UplinkStatus::Offline(e))) => {
                format!("offline ({a}): {e}")
            }
            (Some(a), _) => format!("connecting to {a}…"),
        }
    }

    pub fn forget_device(&self, id: String) {
        if let (Some(r), Some(id)) = (self.remote(), tonearm_remote::DeviceId::parse(&id)) {
            if self.target().is_some_and(|t| t.device_id() == id) {
                self.control_local();
            }
            r.forget(&id);
        }
    }

    /// Sends this device's Navidrome and Jellyfin servers (with their
    /// credentials) to another of the owner's paired devices, so it can stream
    /// from them itself (PROTOCOL.md §17). Returns that device's name.
    pub fn share_servers(&self, device_id: String) -> Result<String, CoreError> {
        let id = tonearm_remote::DeviceId::parse(&device_id)
            .ok_or_else(|| failed("invalid device id"))?;
        let r = self
            .remote()
            .ok_or_else(|| failed("remote control is off"))?;
        let sources = self.app.shareable_sources().map_err(failed)?;
        r.share_sources(&id, &sources).map_err(failed)
    }

    /// Removes another device from the hub: it leaves every device's list and
    /// must pair with the hub again to come back.
    pub fn remove_from_hub(&self, id: String) -> Result<(), CoreError> {
        let id = tonearm_remote::DeviceId::parse(&id).ok_or_else(|| failed("invalid device id"))?;
        let r = self
            .remote()
            .ok_or_else(|| failed("remote control is off"))?;
        r.remove_from_hub(&id).map_err(failed)
    }

    /// Controls another paired device; returns its name. Playback calls
    /// (`now_playing`, `queue`, `command`, `play_tracks`…) then act on it.
    pub fn control_device(&self, id: String) -> Result<String, CoreError> {
        let id = tonearm_remote::DeviceId::parse(&id).ok_or_else(|| failed("invalid device id"))?;
        let t = self.remote_or_err()?.control(&id).map_err(failed)?;
        let name = t.name();
        self.set_target(Some(t));
        Ok(name)
    }

    /// Back to controlling this device.
    pub fn control_local(&self) {
        self.set_target(None);
    }

    /// Name of the controlled device, if it is not this one.
    pub fn controlling(&self) -> Option<String> {
        self.target().map(|t| t.name())
    }

    /// Moves the controlled device's playback to this device.
    pub fn play_here(&self) -> Result<(), CoreError> {
        let t = self
            .target()
            .ok_or_else(|| failed("not controlling another device"))?;
        self.remote_or_err()?.play_here(&t).map_err(failed)?;
        self.control_local();
        Ok(())
    }

    /// Moves this device's playback to device `id` and starts controlling it.
    pub fn play_there(&self, id: String) -> Result<String, CoreError> {
        let parsed =
            tonearm_remote::DeviceId::parse(&id).ok_or_else(|| failed("invalid device id"))?;
        let r = self.remote_or_err()?;
        let t = r.control(&parsed).map_err(failed)?;
        r.play_there(&t).map_err(failed)?;
        let name = t.name();
        self.set_target(Some(t));
        Ok(name)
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
                    stream_kbps: match tonearm_app::sources::stream_quality(&p) {
                        tonearm_app::sources::StreamQuality::Original => 0,
                        tonearm_app::sources::StreamQuality::Mp3(k) => k,
                    },
                }
            })
            .collect())
    }

    /// Adds a folder of this device to the library (scan with `sync_all`).
    pub fn add_music_folder(&self, path: String) -> Result<(), CoreError> {
        self.app
            .add_music_folder(std::path::Path::new(&path))
            .map(|_| ())
            .map_err(failed)
    }

    /// Folders of this device in the library.
    pub fn music_folders(&self) -> Vec<String> {
        self.app
            .music_folders()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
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

    /// Stream quality of a server: 0 = original files, or MP3 at 128, 192
    /// or 320 kbps (for slow links). Applies from the next item.
    pub fn set_source_quality(&self, id: i64, mp3_kbps: u32) -> Result<(), CoreError> {
        use tonearm_app::sources::StreamQuality;
        let q = match mp3_kbps {
            0 => StreamQuality::Original,
            k if StreamQuality::MP3_RATES.contains(&k) => StreamQuality::Mp3(k),
            k => return Err(failed(format!("unsupported bitrate {k}"))),
        };
        self.app
            .set_stream_quality(ProviderId(id), q)
            .map_err(|e| failed(e.message))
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
}

impl Core {
    fn remote(&self) -> Option<Arc<RemoteService>> {
        self.remote.lock().unwrap().clone()
    }

    fn remote_or_err(&self) -> Result<Arc<RemoteService>, CoreError> {
        self.remote()
            .ok_or_else(|| failed("remote control is not started"))
    }

    fn target(&self) -> Option<Arc<RemoteControl>> {
        self.target.lock().unwrap().clone().filter(|t| t.is_alive())
    }

    /// Switches the controlled device and forwards its changes to the listener.
    fn set_target(&self, t: Option<Arc<RemoteControl>>) {
        *self.target.lock().unwrap() = t.clone();
        let cb = self.callback.lock().unwrap().clone();
        if let Some(cb) = &cb {
            cb.on_player_changed();
        }
        let (Some(t), Some(cb)) = (t, cb) else { return };
        let mut rx = t.subscribe();
        std::thread::spawn(move || {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let closed = matches!(rx.blocking_recv(), Err(RecvError::Closed));
                cb.on_player_changed();
                if closed || !t.is_alive() {
                    return;
                }
            }
        });
    }

    pub(crate) fn tracks(&self, ids: &[i64]) -> Result<Vec<Track>, CoreError> {
        ids.iter()
            .map(|id| self.app.library().get_track(TrackId(*id)).map_err(failed))
            .collect()
    }
}

/// The reason a remote command failed, without protocol prefixes.
fn remote_message(e: &tonearm_app::remote::RemoteServiceError) -> String {
    use tonearm_app::remote::RemoteServiceError as E;
    match e {
        E::Remote(tonearm_remote::RemoteError::Response(b)) => b.message.clone(),
        other => other.to_string(),
    }
}

fn player_command(command: Command) -> PlayerCommand {
    let repeat = |m| match m {
        RepeatMode::Off => Repeat::Off,
        RepeatMode::All => Repeat::All,
        RepeatMode::One => Repeat::One,
    };
    match command {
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
        Command::Move { uid, to } => PlayerCommand::QueueMove {
            uid,
            to: to as usize,
            if_version: None,
        },
    }
}

fn queue_entries(
    cur: Option<usize>,
    items: Vec<tonearm_remote::model::QueueItem>,
) -> Vec<QueueEntry> {
    items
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

fn now_playing_of(s: &PlayerState, position_ms: u64) -> NowPlaying {
    let item = s.current.as_ref().map(|c| &c.item);
    NowPlaying {
        has_item: item.is_some(),
        title: item.map(|i| i.meta.title.clone()).unwrap_or_default(),
        artist: item.and_then(|i| i.meta.artist.clone()).unwrap_or_default(),
        album: item.and_then(|i| i.meta.album.clone()).unwrap_or_default(),
        playing: matches!(s.playback, Playback::Playing | Playback::Buffering),
        buffering: s.playback == Playback::Buffering,
        position_ms,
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

fn device_item(d: tonearm_app::remote::RemoteDevice) -> DeviceItem {
    let detail = match d.state.as_ref().and_then(|s| {
        s.current
            .as_ref()
            .map(|c| (s.playback, c.item.meta.title.clone()))
    }) {
        Some((Playback::Playing, t)) => format!("Playing: {t}"),
        Some((_, t)) => format!("Paused: {t}"),
        None => String::new(),
    };
    DeviceItem {
        id: d.id.map(|i| i.to_string()).unwrap_or_default(),
        name: d.name,
        kind: serde_json::to_value(d.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        online: d.online,
        paired: d.paired,
        is_hub: d.is_hub,
        address: d.addr.unwrap_or_default(),
        detail,
        in_hub: d.in_hub,
    }
}

/// The player's change stream (state and queue events).
fn tonearm_remote_subscribe(
    app: &AppCore,
) -> tokio::sync::broadcast::Receiver<tonearm_remote::backend::BackendEvent> {
    tonearm_remote::backend::PlayerBackend::subscribe(app.player().as_ref())
}
