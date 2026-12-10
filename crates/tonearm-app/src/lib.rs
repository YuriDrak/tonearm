//! AppCore facade (ARCHITECTURE.md §5): one object per process that owns the
//! library database, the local sources and the player service. Frontends
//! (desktop UI, MPRIS, the headless daemon, the remote-control server) talk
//! only to [`AppCore`].
//!
//! * Library queries are synchronous; UIs call them off their main thread.
//! * The player's commands and state are the remote-control protocol's
//!   (`PlayerCommand`, `PlayerState`), so local and remote control share one API.

pub mod history;
pub mod player;
pub mod queue;
pub mod remote;
pub mod resolve;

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

/// See crate docs.
#[derive(Debug)]
pub struct AppCore {
    db: Arc<Database>,
    player: Arc<Player>,
    data_dir: PathBuf,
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
        let resolver = Arc::new(LibraryResolver::new(db.clone()));
        let player = Player::start(output, db.clone(), resolver, cfg.player)?;
        Ok(AppCore {
            db,
            player,
            data_dir: cfg.data_dir,
        })
    }

    pub fn library(&self) -> &Arc<Database> {
        &self.db
    }

    pub fn player(&self) -> &Arc<Player> {
        &self.player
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

    /// Saves state and stops playback threads.
    pub fn shutdown(&self) {
        self.player.shutdown();
    }
}
