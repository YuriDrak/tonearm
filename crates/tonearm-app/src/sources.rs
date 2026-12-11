//! Media sources in the app: secrets, per-kind dispatch (test, sync, stream
//! locator) and the media opener the engine uses for local files and HTTP
//! streams.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tonearm_core::model::{Provider, ProviderKind, Track};
use tonearm_library::Database;
use tonearm_playback::MediaOpener;
use tonearm_playback::symphonia::core::io::MediaSource;
use tonearm_sources::CancelFlag;
use tonearm_sources::audiobookshelf::{self, AbsConfig, AbsError};
use tonearm_sources::http::{Client, StreamReader};
use tonearm_sources::jellyfin::{self, Flavor, JellyfinConfig, JellyfinError};
use tonearm_sources::kodi::{self, KodiConfig, KodiError};
use tonearm_sources::plex::{self, PlexConfig, PlexError};
use tonearm_sources::smb::{self, SmbConfig, SmbError};
use tonearm_sources::subsonic::{self, SubsonicConfig, SubsonicError};
use tonearm_sources::sync::{Progress, SyncMode, SyncReport};
use tonearm_sources::webdav::{self, WebDavConfig, WebDavError};

/// Secrets (passwords, tokens) by key, in a file readable only by the user.
/// Provider records hold only the key (`secret_ref`).
#[derive(Debug)]
pub struct SecretStore {
    path: PathBuf,
    map: Mutex<HashMap<String, String>>,
}

impl SecretStore {
    pub fn open(path: PathBuf) -> Self {
        let map = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        SecretStore {
            path,
            map: Mutex::new(map),
        }
    }

    fn save(&self, map: &HashMap<String, String>) {
        if let Ok(b) = serde_json::to_vec(map)
            && let Err(e) = tonearm_remote::store::write_private(&self.path, &b)
        {
            tracing::warn!(error = %e, "cannot save secrets");
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.map.lock().unwrap().get(key).cloned()
    }

    pub fn set(&self, key: &str, value: &str) {
        let mut m = self.map.lock().unwrap();
        m.insert(key.to_owned(), value.to_owned());
        self.save(&m);
    }

    pub fn remove(&self, key: &str) {
        let mut m = self.map.lock().unwrap();
        if m.remove(key).is_some() {
            self.save(&m);
        }
    }
}

/// Why a source operation failed, for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceErrorKind {
    Auth,
    Unreachable,
    TooOld,
    Config,
    Unsupported,
    Other,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct SourceError {
    pub kind: SourceErrorKind,
    pub message: String,
}

impl SourceError {
    pub fn new(kind: SourceErrorKind, message: impl Into<String>) -> Self {
        SourceError {
            kind,
            message: message.into(),
        }
    }
}

impl From<SubsonicError> for SourceError {
    fn from(e: SubsonicError) -> Self {
        let kind = match &e {
            SubsonicError::Auth => SourceErrorKind::Auth,
            SubsonicError::TooOld(_) => SourceErrorKind::TooOld,
            SubsonicError::Http(_) => SourceErrorKind::Unreachable,
            SubsonicError::Config(_) => SourceErrorKind::Config,
            _ => SourceErrorKind::Other,
        };
        SourceError::new(kind, e.to_string())
    }
}

impl From<JellyfinError> for SourceError {
    fn from(e: JellyfinError) -> Self {
        let kind = match &e {
            JellyfinError::Auth => SourceErrorKind::Auth,
            JellyfinError::Http(_) => SourceErrorKind::Unreachable,
            JellyfinError::Config(_) => SourceErrorKind::Config,
            _ => SourceErrorKind::Other,
        };
        SourceError::new(kind, e.to_string())
    }
}

macro_rules! source_error_from {
    ($t:ty, auth: $($auth:pat_param)|+, http: $http:pat_param, config: $config:pat_param, old: $old:pat_param) => {
        impl From<$t> for SourceError {
            fn from(e: $t) -> Self {
                #[allow(unreachable_patterns)]
                let kind = match &e {
                    $($auth)|+ => SourceErrorKind::Auth,
                    $http => SourceErrorKind::Unreachable,
                    $config => SourceErrorKind::Config,
                    $old => SourceErrorKind::TooOld,
                    _ => SourceErrorKind::Other,
                };
                SourceError::new(kind, e.to_string())
            }
        }
    };
}
source_error_from!(PlexError, auth: PlexError::Auth, http: PlexError::Http(_), config: PlexError::Config(_), old: PlexError::Auth);
source_error_from!(AbsError, auth: AbsError::Auth, http: AbsError::Http(_), config: AbsError::Config(_), old: AbsError::Auth);
source_error_from!(WebDavError, auth: WebDavError::Auth, http: WebDavError::Http(_), config: WebDavError::Config(_), old: WebDavError::Auth);
source_error_from!(SmbError, auth: SmbError::Auth | SmbError::Anonymous, http: SmbError::Smb(_), config: SmbError::Config(_), old: SmbError::Auth);
source_error_from!(KodiError, auth: KodiError::Auth, http: KodiError::Http(_), config: KodiError::Config(_), old: KodiError::TooOld(_));

impl From<tonearm_sources::local::LocalError> for SourceError {
    fn from(e: tonearm_sources::local::LocalError) -> Self {
        SourceError::new(SourceErrorKind::Other, e.to_string())
    }
}

fn unsupported(kind: ProviderKind) -> SourceError {
    SourceError::new(
        SourceErrorKind::Unsupported,
        format!("{kind} sources are not supported yet"),
    )
}

fn need_secret(secret: Option<&str>) -> Result<&str, SourceError> {
    secret.ok_or_else(|| {
        SourceError::new(
            SourceErrorKind::Auth,
            "no password or token stored for this source",
        )
    })
}

/// A source ready to save: possibly rewritten config (user id…) and the
/// secret to store (a token may replace the password).
#[derive(Debug, Clone)]
pub struct Prepared {
    pub config: Value,
    pub secret: Option<String>,
    /// Description of the server for the UI.
    pub about: String,
}

/// Tests a configuration (logging in where the API needs it) before it is saved.
pub fn prepare(
    kind: ProviderKind,
    config: Value,
    secret: Option<&str>,
) -> Result<Prepared, SourceError> {
    match kind {
        ProviderKind::Local => Ok(Prepared {
            config,
            secret: None,
            about: "This device".into(),
        }),
        ProviderKind::Subsonic => {
            let cfg = SubsonicConfig::from_json(&config)?;
            let info = subsonic::ping(&Client::default(), &cfg, need_secret(secret)?)?;
            let about = format!(
                "{} {} (API {}{})",
                info.server_type.as_deref().unwrap_or("Subsonic"),
                info.server_version.as_deref().unwrap_or(""),
                info.api_version,
                if info.open_subsonic {
                    ", OpenSubsonic"
                } else {
                    ""
                }
            );
            Ok(Prepared {
                config,
                secret: secret.map(str::to_owned),
                about,
            })
        }
        ProviderKind::Jellyfin | ProviderKind::Emby => {
            let mut cfg = JellyfinConfig::from_json(&config)?;
            cfg.flavor = if kind == ProviderKind::Emby {
                Flavor::Emby
            } else {
                Flavor::Jellyfin
            };
            if cfg.device_id.is_empty() {
                cfg.device_id = random_id();
            }
            let client = Client::default();
            let info = jellyfin::server_info(&client, &cfg)?;
            let login = jellyfin::login(&client, &cfg, need_secret(secret)?)?;
            cfg.user_id = login.user_id;
            Ok(Prepared {
                config: serde_json::to_value(&cfg).unwrap_or_default(),
                secret: Some(login.token),
                about: format!("{} {} ({})", info.product, info.version, info.name),
            })
        }
        ProviderKind::Plex => {
            let mut cfg = PlexConfig::from_json(&config)?;
            if cfg.client_id.is_empty() {
                cfg.client_id = random_id();
            }
            let token = need_secret(secret)?;
            let info = plex::identity(&Client::default(), &cfg, token)?;
            if cfg.server_name.is_empty() {
                cfg.server_name = info.machine_id.clone();
            }
            Ok(Prepared {
                config: serde_json::to_value(&cfg).unwrap_or_default(),
                secret: Some(token.to_owned()),
                about: format!("Plex Media Server {}", info.version),
            })
        }
        ProviderKind::Audiobookshelf => {
            let cfg = AbsConfig::from_json(&config)?;
            let client = Client::default();
            let version = audiobookshelf::status(&client, &cfg)?;
            let token = audiobookshelf::login(&client, &cfg, need_secret(secret)?)?;
            Ok(Prepared {
                config,
                secret: Some(token),
                about: format!("Audiobookshelf {version}"),
            })
        }
        ProviderKind::Kodi => {
            let cfg = KodiConfig::from_json(&config)?;
            let v = kodi::version(&Client::default(), &cfg, secret)?;
            Ok(Prepared {
                config,
                secret: secret.map(str::to_owned),
                about: format!("Kodi (JSON-RPC {v})"),
            })
        }
        ProviderKind::Webdav => {
            let cfg = WebDavConfig::from_json(&config)?;
            let root = cfg.roots().remove(0);
            let n = webdav::list(&Client::default(), &cfg, secret, &root)?.len();
            Ok(Prepared {
                config,
                secret: secret.map(str::to_owned),
                about: format!("WebDAV folder with {n} entries"),
            })
        }
        ProviderKind::Smb => {
            let cfg = SmbConfig::from_json(&config)?;
            let n = smb::test(&cfg, need_secret(secret)?)?;
            Ok(Prepared {
                config,
                secret: secret.map(str::to_owned),
                about: format!("SMB share \\\\{}\\{} ({n} entries)", cfg.host, cfg.share),
            })
        }
        other => Err(unsupported(other)),
    }
}

fn random_id() -> String {
    use rand::Rng;
    let b: [u8; 12] = rand::thread_rng().r#gen();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Syncs one provider.
pub fn sync(
    db: &Database,
    provider: &Provider,
    secret: Option<&str>,
    full: bool,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, SourceError> {
    let mode = if full {
        SyncMode::Full
    } else {
        SyncMode::Differential
    };
    match provider.kind {
        ProviderKind::Local => Ok(tonearm_sources::local::sync(
            db,
            provider.id,
            mode,
            cancel,
            progress,
        )?),
        ProviderKind::Subsonic => Ok(subsonic::sync(
            db,
            provider,
            need_secret(secret)?,
            mode,
            cancel,
            progress,
        )?),
        ProviderKind::Jellyfin | ProviderKind::Emby => Ok(jellyfin::sync(
            db,
            provider,
            need_secret(secret)?,
            mode,
            cancel,
            progress,
        )?),
        ProviderKind::Plex => Ok(plex::sync(
            db,
            provider,
            need_secret(secret)?,
            mode,
            cancel,
            progress,
        )?),
        ProviderKind::Audiobookshelf => Ok(audiobookshelf::sync(
            db,
            provider,
            need_secret(secret)?,
            mode,
            cancel,
            progress,
        )?),
        ProviderKind::Kodi => Ok(kodi::sync(db, provider, secret, mode, cancel, progress)?),
        ProviderKind::Webdav => Ok(webdav::sync(db, provider, secret, mode, cancel, progress)?),
        ProviderKind::Smb => Ok(smb::sync(
            db,
            provider,
            need_secret(secret)?,
            mode,
            cancel,
            progress,
        )?),
        other => Err(unsupported(other)),
    }
}

/// Stream quality of a remote source. Transcoding trades fidelity for a
/// start in a fraction of the time on a slow link (the owner's Navidrome
/// through a tunnel: ~0.3 MB/s against ~0.09 MB/s for MP3 at 192 kbps).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamQuality {
    #[default]
    Original,
    /// MP3 at this bitrate (kbps). MP3, not Opus: the decoder has no Opus.
    Mp3(u32),
}

impl StreamQuality {
    /// The bitrates offered.
    pub const MP3_RATES: [u32; 3] = [128, 192, 320];
}

/// The source's stream quality (Navidrome and Jellyfin).
pub fn stream_quality(p: &Provider) -> StreamQuality {
    let codec = p.config.get("transcode").and_then(|v| v.as_str());
    let kbps = p
        .config
        .get("max_bitrate_kbps")
        .and_then(serde_json::Value::as_u64)
        .map_or(192, |k| k as u32);
    match codec {
        Some("mp3") => StreamQuality::Mp3(kbps),
        _ => StreamQuality::Original,
    }
}

/// Sets the source's stream quality in its config (saved by the caller).
pub fn set_stream_quality(p: &mut Provider, q: StreamQuality) -> Result<(), SourceError> {
    if !matches!(
        p.kind,
        ProviderKind::Subsonic | ProviderKind::Jellyfin | ProviderKind::Emby
    ) {
        return Err(unsupported(p.kind));
    }
    let Some(cfg) = p.config.as_object_mut() else {
        return Err(SourceError::new(
            SourceErrorKind::Other,
            "bad source config",
        ));
    };
    match q {
        StreamQuality::Original => {
            cfg.remove("transcode");
            cfg.remove("max_bitrate_kbps");
        }
        StreamQuality::Mp3(kbps) => {
            cfg.insert("transcode".into(), "mp3".into());
            cfg.insert("max_bitrate_kbps".into(), kbps.into());
        }
    }
    Ok(())
}

/// What the engine opens for a track of a remote provider.
pub fn stream_locator(provider: &Provider, secret: Option<&str>, track: &Track) -> Option<String> {
    match provider.kind {
        ProviderKind::Subsonic => {
            let cfg = SubsonicConfig::from_json(&provider.config).ok()?;
            Some(subsonic::stream_url(&cfg, secret?, &track.remote_id))
        }
        ProviderKind::Jellyfin | ProviderKind::Emby => {
            let cfg = JellyfinConfig::from_json(&provider.config).ok()?;
            Some(jellyfin::stream_url(&cfg, secret?, &track.remote_id))
        }
        ProviderKind::Plex => {
            let cfg = PlexConfig::from_json(&provider.config).ok()?;
            Some(plex::stream_url(&cfg, secret?, track.path.as_deref()?))
        }
        ProviderKind::Audiobookshelf => {
            let cfg = AbsConfig::from_json(&provider.config).ok()?;
            audiobookshelf::stream_url(&cfg, secret?, &track.remote_id)
        }
        ProviderKind::Kodi => {
            let cfg = KodiConfig::from_json(&provider.config).ok()?;
            kodi::stream_url(&cfg, secret, track.path.as_deref()?)
        }
        ProviderKind::Webdav => {
            let cfg = WebDavConfig::from_json(&provider.config).ok()?;
            webdav::stream_url(&cfg, secret, &track.remote_id)
        }
        ProviderKind::Smb => {
            let cfg = SmbConfig::from_json(&provider.config).ok()?;
            Some(smb::locator(&cfg, secret?, &track.remote_id))
        }
        _ => None,
    }
}

/// Opens local paths and `http(s)` URLs for the engine.
#[derive(Debug, Default)]
pub struct AppOpener {
    client: Client,
}

/// A range reader as a symphonia source. The mutex only provides `Sync`;
/// the decoder thread is the sole user.
struct HttpMedia(Mutex<StreamReader>);

impl Read for HttpMedia {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .read(buf)
    }
}

impl Seek for HttpMedia {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .seek(pos)
    }
}

impl MediaSource for HttpMedia {
    fn is_seekable(&self) -> bool {
        self.0.lock().map(|r| r.is_seekable()).unwrap_or(false)
    }
    fn byte_len(&self) -> Option<u64> {
        self.0.lock().ok().and_then(|r| r.len())
    }
}

/// An SMB file as a symphonia source (same pattern as [`HttpMedia`]).
struct SmbMedia(Mutex<smb::SmbReader>);

impl Read for SmbMedia {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .read(buf)
    }
}

impl Seek for SmbMedia {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .seek(pos)
    }
}

impl MediaSource for SmbMedia {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        self.0.lock().ok().map(|r| r.len())
    }
}

impl MediaOpener for AppOpener {
    fn open(&self, locator: &str) -> std::io::Result<Box<dyn MediaSource>> {
        if locator.starts_with("smb://") {
            let r = smb::open_locator(locator).map_err(std::io::Error::other)?;
            return Ok(Box::new(SmbMedia(Mutex::new(r))));
        }
        if locator.starts_with("http://") || locator.starts_with("https://") {
            let r = self.client.stream(locator).map_err(std::io::Error::other)?;
            Ok(Box::new(HttpMedia(Mutex::new(r))))
        } else {
            Ok(Box::new(std::fs::File::open(Path::new(locator))?))
        }
    }
}
