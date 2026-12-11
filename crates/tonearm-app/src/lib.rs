//! AppCore facade (ARCHITECTURE.md §5): one object per process that owns the
//! library database, the local sources and the player service. Frontends
//! (desktop UI, MPRIS, the headless daemon, the remote-control server) talk
//! only to [`AppCore`].
//!
//! * Library queries are synchronous; UIs call them off their main thread.
//! * The player's commands and state are the remote-control protocol's
//!   (`PlayerCommand`, `PlayerState`), so local and remote control share one API.

pub mod art;
pub mod dsp;
pub mod history;
pub mod m3u;
pub mod player;
pub mod queue;
pub mod remote;
pub mod resolve;
pub mod sources;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use tonearm_core::model::{NewProvider, ProviderFlags, ProviderKind, Track};
use tonearm_core::{ProviderId, settings};
use tonearm_library::Database;
use tonearm_playback::output::Output;
use tonearm_remote::model::NewItem;
use tonearm_sources::CancelFlag;
use tonearm_sources::local::{self, LocalConfig, LocalRoot, Progress, SyncMode, SyncReport};

pub use history::Thresholds;
pub use player::{Player, PlayerOptions};
pub use queue::PlayQueue;
pub use resolve::{LibraryResolver, Resolved, Resolver};
pub use tonearm_remote::model::{
    InsertAt, NamedPosition, Playback, PlayerState, QueueItem, Repeat,
};
pub use tonearm_remote::request::PlayerCommand;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error(transparent)]
    Engine(#[from] tonearm_playback::EngineError),
    #[error(transparent)]
    Local(#[from] tonearm_sources::local::LocalError),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T, E = AppError> = std::result::Result<T, E>;

/// Where the app keeps its files.
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub data_dir: PathBuf,
    pub player: PlayerOptions,
}

impl AppConfig {
    /// `$XDG_DATA_HOME/tonearm` (or `~/.local/share/tonearm`).
    pub fn default_data_dir() -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("tonearm")
    }
}

/// The stored output format (A16.8), for frontends that open the device
/// before the core: rate cap, fixed rate, sample format.
pub fn stored_output_format(data_dir: &Path) -> tonearm_core::dsp::output_format::OutputFormat {
    Database::open(data_dir.join("library.db"))
        .and_then(|db| db.setting(&settings::OUTPUT_FORMAT))
        .unwrap_or_default()
}

/// See crate docs.
#[derive(Debug)]
pub struct AppCore {
    db: Arc<Database>,
    player: Arc<Player>,
    secrets: Arc<sources::SecretStore>,
    art: art::Artwork,
    data_dir: PathBuf,
    events: tokio::sync::broadcast::Sender<AppEvent>,
}

/// Things that happened outside a direct call, for the UI to show.
#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    /// A paired device shared a server with this one (`sources.share`).
    SourceShared { name: String, from: String },
    /// A shared server finished its first sync (`Err`: why not).
    SourceSynced {
        name: String,
        result: std::result::Result<String, String>,
    },
}

/// A server's settings and credential, as sent to another of the owner's
/// devices (PROTOCOL.md §17). Only Navidrome/Subsonic and Jellyfin.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedSource {
    pub kind: tonearm_core::model::ProviderKind,
    pub name: String,
    pub config: serde_json::Value,
    /// Password (Subsonic) or access token (Jellyfin).
    pub secret: Option<String>,
}

/// Adds or updates a shared server (see [`AppCore::import_source`]).
fn import_shared(
    db: &Database,
    secrets: &sources::SecretStore,
    s: &SharedSource,
) -> Result<ProviderId> {
    if !matches!(s.kind, ProviderKind::Subsonic | ProviderKind::Jellyfin) {
        return Err(AppError::Invalid(format!(
            "{} servers cannot be shared",
            s.kind.as_str()
        )));
    }
    let candidate = tonearm_core::model::Provider {
        id: ProviderId(0),
        kind: s.kind,
        name: s.name.clone(),
        config: s.config.clone(),
        secret_ref: None,
        flags: ProviderFlags::default(),
        created_at: 0,
        display_order: 0,
    };
    let key = resolve::server_key(&candidate);
    let existing = db
        .providers()?
        .into_iter()
        .find(|p| p.kind == s.kind && resolve::server_key(p) == key);
    let mut p = match existing {
        Some(p) => p,
        None => db.create_provider(&NewProvider {
            kind: s.kind,
            name: s.name.clone(),
            config: s.config.clone(),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })?,
    };
    if let Some(secret) = &s.secret {
        let k = p
            .secret_ref
            .clone()
            .unwrap_or_else(|| format!("provider-{}", p.id.0));
        secrets.set(&k, secret);
        if p.secret_ref.is_none() {
            p.secret_ref = Some(k);
            db.update_provider(&p)?;
        }
    }
    Ok(p.id)
}

/// Handles `sources.share` from a paired device: stores the server and
/// syncs it in the background, reporting both as [`AppEvent`]s.
fn share_handler(
    db: Arc<Database>,
    secrets: Arc<sources::SecretStore>,
    events: tokio::sync::broadcast::Sender<AppEvent>,
) -> player::ExtensionHandler {
    Arc::new(move |t, body, from| {
        if t != "sources.share" {
            return Err(format!("unsupported request {t}"));
        }
        #[derive(serde::Deserialize)]
        struct B {
            sources: Vec<SharedSource>,
        }
        let b: B = serde_json::from_value(body).map_err(|e| e.to_string())?;
        let mut added = Vec::new();
        for s in &b.sources {
            let id = import_shared(&db, &secrets, s).map_err(|e| e.to_string())?;
            added.push(id);
            let _ = events.send(AppEvent::SourceShared {
                name: s.name.clone(),
                from: from.to_owned(),
            });
        }
        tracing::info!(count = added.len(), %from, "servers shared with this device");
        let (db, secrets, events) = (db.clone(), secrets.clone(), events.clone());
        let ids = added.clone();
        std::thread::spawn(move || {
            for id in ids {
                let Ok(p) = db.get_provider(id) else { continue };
                let secret = p.secret_ref.as_deref().and_then(|k| secrets.get(k));
                let r = sources::sync(
                    &db,
                    &p,
                    secret.as_deref(),
                    false,
                    &Default::default(),
                    &mut |_| {},
                );
                let _ = events.send(AppEvent::SourceSynced {
                    name: p.name.clone(),
                    result: r.map(|rep| rep.summary()).map_err(|e| e.to_string()),
                });
            }
        });
        Ok(serde_json::json!({ "added": added.len() }))
    })
}

impl AppCore {
    /// Opens the library in `cfg.data_dir` and starts the player on `output`.
    pub fn open(cfg: AppConfig, output: Box<dyn Output>) -> Result<AppCore> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let db = Arc::new(Database::open(cfg.data_dir.join("library.db"))?);
        Self::with_database(db, cfg, output)
    }

    /// Uses an already open database (tests use an in-memory one).
    pub fn with_database(
        db: Arc<Database>,
        mut cfg: AppConfig,
        output: Box<dyn Output>,
    ) -> Result<AppCore> {
        cfg.player.thresholds = Thresholds {
            played_pct: db.setting(&settings::PLAYED_THRESHOLD_PCT)?,
            skip_s: db.setting(&settings::SKIP_THRESHOLD_S)?,
        };
        cfg.player.queues_retained = db.setting(&settings::QUEUES_RETAINED)?;
        // Processing, speed/pitch, transitions and skip silence as stored (A16).
        let (profile, bypass) = dsp::startup_dsp(&db)?;
        cfg.player.engine.dsp = profile;
        cfg.player.engine.dsp_bypass = bypass;
        // Snapped: values stored before snapping existed (1.0028×) must not
        // keep the time-stretch engaged.
        use tonearm_core::dsp::config::ranges;
        cfg.player.engine.speed = ranges::SPEED.snap(db.setting(&settings::PLAYBACK_SPEED)?);
        cfg.player.engine.pitch =
            ranges::PITCH_SEMITONES.snap(db.setting(&settings::PLAYBACK_PITCH)?);
        cfg.player.engine.resampler = db.setting(&settings::OUTPUT_FORMAT)?.resampler;
        let stored = db.setting(&settings::PLAYBACK_TRANSITIONS)?;
        if stored != settings::TransitionSettings::default() {
            cfg.player.engine.transitions = dsp::transitions(&stored);
        }
        let skip = db.setting(&settings::DSP_SKIP_SILENCE)?;
        cfg.player.skip_silence = skip;
        cfg.player.engine.skip_silence = skip == settings::SkipSilence::On;
        std::fs::create_dir_all(&cfg.data_dir)?;
        let secrets = Arc::new(sources::SecretStore::open(
            cfg.data_dir.join("secrets.json"),
        ));
        let resolver = Arc::new(LibraryResolver::with_secrets(db.clone(), secrets.clone()));
        let opener = Arc::new(sources::AppOpener::default());
        let player = Player::start(output, db.clone(), resolver, opener, cfg.player)?;
        let art = art::Artwork::new(db.clone(), secrets.clone(), &cfg.data_dir);
        let events = tokio::sync::broadcast::channel(32).0;
        player.set_extension_handler(share_handler(db.clone(), secrets.clone(), events.clone()));
        Ok(AppCore {
            db,
            player,
            secrets,
            art,
            data_dir: cfg.data_dir,
            events,
        })
    }

    /// Events for the UI (servers shared by other devices, their sync).
    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }

    /// A Navidrome or Jellyfin source with its credential, to send to
    /// another of the owner's paired devices.
    pub fn export_source(&self, id: ProviderId) -> Result<SharedSource> {
        let p = self.db.get_provider(id)?;
        if !matches!(p.kind, ProviderKind::Subsonic | ProviderKind::Jellyfin) {
            return Err(AppError::Invalid(format!(
                "{} servers cannot be shared",
                p.kind.as_str()
            )));
        }
        Ok(SharedSource {
            kind: p.kind,
            name: p.name,
            config: p.config,
            secret: p.secret_ref.as_deref().and_then(|k| self.secrets.get(k)),
        })
    }

    /// Navidrome and Jellyfin servers configured here.
    pub fn shareable_sources(&self) -> Result<Vec<SharedSource>> {
        self.db
            .providers()?
            .into_iter()
            .filter(|p| matches!(p.kind, ProviderKind::Subsonic | ProviderKind::Jellyfin))
            .map(|p| self.export_source(p.id))
            .collect()
    }

    /// Adds a server shared by another device (or updates the credential of
    /// the same server already here). Returns its id; sync it afterwards.
    pub fn import_source(&self, s: &SharedSource) -> Result<ProviderId> {
        import_shared(&self.db, &self.secrets, s)
    }

    pub fn library(&self) -> &Arc<Database> {
        &self.db
    }

    pub fn player(&self) -> &Arc<Player> {
        &self.player
    }

    /// Album artwork as a cached JPEG file scaled to `size` (blocking).
    pub fn album_art(&self, album: tonearm_core::AlbumId, size: u32) -> Option<PathBuf> {
        self.art.album(album, size)
    }

    /// Artwork of the item playing now on this device.
    pub fn current_art(&self, size: u32) -> Option<PathBuf> {
        let item = self.player.snapshot().current?.item;
        self.media_art(&item.media, size)
    }

    /// Artwork for a queue item of any device, when it is in this library.
    pub fn media_art(&self, media: &tonearm_remote::model::MediaRef, size: u32) -> Option<PathBuf> {
        let r =
            LibraryResolver::with_secrets(self.db.clone(), self.secrets.clone()).resolve(media)?;
        let album = self.db.track_album(r.track?).ok()??;
        self.art.album(album, size)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The local-folders provider, created on first use.
    pub fn local_provider(&self) -> Result<ProviderId> {
        if let Some(p) = self
            .db
            .providers()?
            .into_iter()
            .find(|p| p.kind == ProviderKind::Local)
        {
            return Ok(p.id);
        }
        let p = self.db.create_provider(&NewProvider {
            kind: ProviderKind::Local,
            name: "This device".into(),
            config: serde_json::to_value(LocalConfig::default()).unwrap_or_default(),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })?;
        Ok(p.id)
    }

    /// Adds `path` to the local folders (no-op if already there). Scan with [`AppCore::scan`].
    pub fn add_music_folder(&self, path: &Path) -> Result<ProviderId> {
        let path = path.canonicalize()?;
        if !path.is_dir() {
            return Err(AppError::Invalid(format!(
                "{} is not a folder",
                path.display()
            )));
        }
        let id = self.local_provider()?;
        let mut p = self.db.get_provider(id)?;
        let mut cfg = LocalConfig::from_json(&p.config)
            .map_err(|e| AppError::Invalid(format!("local provider config: {e}")))?;
        if !cfg.roots.iter().any(|r| r.path == path) {
            cfg.roots.push(LocalRoot {
                path,
                media_kind: tonearm_core::model::MediaKind::Music,
            });
            p.config = serde_json::to_value(&cfg).unwrap_or_default();
            self.db.update_provider(&p)?;
        }
        Ok(id)
    }

    /// Configured local folders.
    pub fn music_folders(&self) -> Result<Vec<PathBuf>> {
        let id = self.local_provider()?;
        let cfg = LocalConfig::from_json(&self.db.get_provider(id)?.config).unwrap_or_default();
        Ok(cfg.roots.into_iter().map(|r| r.path).collect())
    }

    /// Scans the local folders (blocking; run it on a worker thread).
    pub fn scan(
        &self,
        full: bool,
        cancel: &CancelFlag,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<SyncReport> {
        let id = self.local_provider()?;
        let mode = if full {
            SyncMode::Full
        } else {
            SyncMode::Differential
        };
        Ok(local::sync(&self.db, id, mode, cancel, progress)?)
    }

    // ---- media sources (A01) ------------------------------------------------

    /// Tests and adds a source. `secret` is the password or token; it goes to
    /// the secret store, never into the provider record.
    pub fn add_source(
        &self,
        kind: ProviderKind,
        name: &str,
        config: serde_json::Value,
        secret: Option<&str>,
    ) -> Result<(ProviderId, String), sources::SourceError> {
        let prepared = sources::prepare(kind, config, secret)?;
        let (config, about) = (prepared.config, prepared.about);
        let secret = prepared.secret.as_deref();
        let other = |e: tonearm_library::LibraryError| {
            sources::SourceError::new(sources::SourceErrorKind::Other, e.to_string())
        };
        let p = self
            .db
            .create_provider(&NewProvider {
                kind,
                name: name.to_owned(),
                config,
                secret_ref: None,
                flags: ProviderFlags::default(),
            })
            .map_err(other)?;
        if let Some(secret) = secret {
            let key = format!("provider-{}", p.id.0);
            self.secrets.set(&key, secret);
            let mut p = p.clone();
            p.secret_ref = Some(key);
            self.db.update_provider(&p).map_err(other)?;
        }
        Ok((p.id, about))
    }

    /// Removes a source, its tracks and its secret.
    pub fn remove_source(&self, id: ProviderId) -> Result<()> {
        let p = self.db.get_provider(id)?;
        if let Some(key) = &p.secret_ref {
            self.secrets.remove(key);
        }
        self.db.delete_provider(id)?;
        self.db.prune_orphans()?;
        Ok(())
    }

    /// Sets a remote source's stream quality (original or transcoded); the
    /// next item started uses it.
    pub fn set_stream_quality(
        &self,
        id: ProviderId,
        q: sources::StreamQuality,
    ) -> Result<(), sources::SourceError> {
        let db_err = |e: tonearm_library::LibraryError| {
            sources::SourceError::new(sources::SourceErrorKind::Other, e.to_string())
        };
        let mut p = self.db.get_provider(id).map_err(db_err)?;
        sources::set_stream_quality(&mut p, q)?;
        self.db.update_provider(&p).map_err(db_err)?;
        tracing::info!(source = id.0, quality = ?q, "stream quality");
        Ok(())
    }

    /// Configured sources, in display order.
    pub fn sources(&self) -> Result<Vec<tonearm_core::model::Provider>> {
        Ok(self.db.providers()?)
    }

    /// Syncs one source (blocking; run it on a worker thread).
    pub fn sync_source(
        &self,
        id: ProviderId,
        full: bool,
        cancel: &CancelFlag,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<SyncReport, sources::SourceError> {
        let p = self.db.get_provider(id).map_err(|e| {
            sources::SourceError::new(sources::SourceErrorKind::Other, e.to_string())
        })?;
        let secret = p.secret_ref.as_deref().and_then(|k| self.secrets.get(k));
        let report = sources::sync(&self.db, &p, secret.as_deref(), full, cancel, progress)?;
        if report.added + report.updated + report.removed > 0 {
            // New or retagged files may bring covers that were missing.
            self.art.retry_missing();
        }
        Ok(report)
    }

    /// Looks again for artwork that was not found before (e.g. once the app
    /// may read image files).
    pub fn retry_missing_art(&self) {
        self.art.retry_missing();
    }

    /// Syncs every source; returns each one's outcome.
    pub fn sync_all(
        &self,
        full: bool,
        cancel: &CancelFlag,
        progress: &mut dyn FnMut(Progress),
    ) -> Vec<(
        tonearm_core::model::Provider,
        Result<SyncReport, sources::SourceError>,
    )> {
        let providers = self.db.providers().unwrap_or_default();
        providers
            .into_iter()
            .map(|p| {
                let r = self.sync_source(p.id, full, cancel, progress);
                (p, r)
            })
            .collect()
    }

    /// Queue items for library tracks (in the given order).
    pub fn items_for(&self, tracks: &[Track]) -> Result<Vec<NewItem>> {
        let providers = self.db.providers()?;
        Ok(tracks
            .iter()
            .filter_map(|t| {
                providers
                    .iter()
                    .find(|p| p.id == t.provider_id)
                    .map(|p| resolve::new_item(p, t))
            })
            .collect())
    }

    /// Replaces the queue with `tracks` and plays from `start`.
    pub fn play_tracks(&self, tracks: &[Track], start: usize) -> Result<()> {
        let items = self.items_for(tracks)?;
        self.player
            .command(PlayerCommand::QueueReplace {
                items,
                start_index: start,
                position_ms: 0,
                play: true,
            })
            .map(|_| ())
            .map_err(|e| AppError::Invalid(e.message))
    }

    /// Adds `tracks` after the current item ("play next") or at the end.
    pub fn enqueue(&self, tracks: &[Track], next: bool) -> Result<()> {
        let items = self.items_for(tracks)?;
        let at = InsertAt::Named(if next {
            NamedPosition::Next
        } else {
            NamedPosition::End
        });
        self.player
            .command(PlayerCommand::QueueInsert {
                at,
                items,
                if_version: None,
            })
            .map(|_| ())
            .map_err(|e| AppError::Invalid(e.message))
    }

    // ---- playlists (A04 §F4.1–F4.3) ----------------------------------------

    /// The library track for a local path, if any.
    fn track_for_path(&self, path: &str) -> Option<tonearm_core::TrackId> {
        let providers = self.db.providers().ok()?;
        providers
            .iter()
            .filter(|p| p.kind == ProviderKind::Local)
            .find_map(|p| self.db.find_track(p.id, path).ok().flatten())
            .map(|t| t.id)
    }

    /// Imports an M3U/M3U8 file as a new playlist named after the file.
    /// Returns the playlist id and how many entries matched library tracks.
    pub fn import_m3u(&self, file: &Path) -> Result<(i64, usize)> {
        let text = String::from_utf8_lossy(&std::fs::read(file)?).into_owned();
        let entries = m3u::parse(&text, file.parent());
        let name = file.file_stem().map_or_else(
            || "Imported".to_owned(),
            |s| s.to_string_lossy().into_owned(),
        );
        let inputs: Vec<tonearm_library::EntryInput> = entries
            .iter()
            .map(|e| tonearm_library::EntryInput {
                track: e
                    .path()
                    .and_then(|p| self.track_for_path(&p.to_string_lossy())),
                path: Some(e.location.clone()),
                title: e.title.clone(),
                duration_ms: e.duration_ms,
            })
            .collect();
        let matched = inputs.iter().filter(|e| e.track.is_some()).count();
        let now = tonearm_remote::now_ms();
        let id = self.db.create_playlist(&name, now)?;
        self.db.set_playlist_entries(id, &inputs, now)?;
        Ok((id, matched))
    }

    /// Writes playlist `id` as extended M3U (paths relative to the file's folder).
    pub fn export_m3u(&self, id: i64, file: &Path) -> Result<usize> {
        let entries: Vec<m3u::M3uEntry> = self
            .db
            .playlist_entries(id)?
            .into_iter()
            .filter_map(|e| {
                let location = e
                    .track
                    .as_ref()
                    .and_then(|t| t.path.clone())
                    .or(e.path.clone())?;
                let title = match &e.track {
                    Some(t) if !t.artist_display.is_empty() => {
                        Some(format!("{} - {}", t.artist_display, t.title))
                    }
                    Some(t) => Some(t.title.clone()),
                    None => e.title.clone(),
                };
                let duration_ms = e
                    .track
                    .as_ref()
                    .and_then(|t| t.duration_ms)
                    .or(e.duration_ms);
                Some(m3u::M3uEntry {
                    location,
                    title,
                    duration_ms,
                })
            })
            .collect();
        std::fs::write(file, m3u::write(&entries, file.parent()))?;
        Ok(entries.len())
    }

    /// Saves the current queue (play order) as a new playlist.
    pub fn save_queue_as_playlist(&self, name: &str) -> Result<i64> {
        let items = self.player.queue_items();
        let resolver = LibraryResolver::with_secrets(self.db.clone(), self.secrets.clone());
        let inputs: Vec<tonearm_library::EntryInput> = items
            .iter()
            .map(|i| tonearm_library::EntryInput {
                track: resolver
                    .resolve_item(&i.media, &i.meta)
                    .and_then(|r| r.track),
                path: i.media.hint.path.clone(),
                title: Some(i.meta.title.clone()),
                duration_ms: i.meta.duration_ms,
            })
            .collect();
        let now = tonearm_remote::now_ms();
        let id = self.db.create_playlist(name, now)?;
        self.db.set_playlist_entries(id, &inputs, now)?;
        Ok(id)
    }

    /// Queue items for a playlist: library tracks, plus entries outside the
    /// library that still exist on disk.
    pub fn playlist_items(&self, id: i64) -> Result<Vec<NewItem>> {
        let providers = self.db.providers()?;
        Ok(self
            .db
            .playlist_entries(id)?
            .into_iter()
            .filter_map(|e| match &e.track {
                Some(t) => providers
                    .iter()
                    .find(|p| p.id == t.provider_id)
                    .map(|p| resolve::new_item(p, t)),
                None => {
                    let path = e.path.clone().filter(|p| Path::new(p).is_file())?;
                    Some(NewItem {
                        media: tonearm_remote::model::MediaRef {
                            source: tonearm_remote::model::SourceRef {
                                kind: "local".into(),
                                server: "0000000000000000".into(),
                            },
                            id: path.clone(),
                            hint: tonearm_remote::model::MediaHint {
                                path: Some(path),
                                ..Default::default()
                            },
                        },
                        meta: tonearm_remote::model::ItemMeta {
                            title: e.display_title(),
                            duration_ms: e.duration_ms,
                            ..Default::default()
                        },
                        origin: tonearm_remote::model::Origin::User,
                    })
                }
            })
            .collect())
    }

    /// Saves state and stops playback threads.
    pub fn shutdown(&self) {
        self.player.shutdown();
    }
}
