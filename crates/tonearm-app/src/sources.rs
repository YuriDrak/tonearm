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
use tonearm_sources::http::{Client, RangeReader};
use tonearm_sources::subsonic::{self, SubsonicConfig, SubsonicError};
use tonearm_sources::sync::{Progress, SyncMode, SyncReport};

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

/// Checks a configuration before it is saved. Returns a description of the server.
pub fn test(
    kind: ProviderKind,
    config: &Value,
    secret: Option<&str>,
) -> Result<String, SourceError> {
    match kind {
        ProviderKind::Local => Ok("This device".into()),
        ProviderKind::Subsonic => {
            let cfg = SubsonicConfig::from_json(config)?;
            let info = subsonic::ping(&Client::default(), &cfg, need_secret(secret)?)?;
            Ok(format!(
                "{} {} (API {}{})",
                info.server_type.as_deref().unwrap_or("Subsonic"),
                info.server_version.as_deref().unwrap_or(""),
                info.api_version,
                if info.open_subsonic {
                    ", OpenSubsonic"
                } else {
                    ""
                }
            ))
        }
        other => Err(unsupported(other)),
    }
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
        other => Err(unsupported(other)),
    }
}

/// What the engine opens for a track of a remote provider.
pub fn stream_locator(provider: &Provider, secret: Option<&str>, track: &Track) -> Option<String> {
    match provider.kind {
        ProviderKind::Subsonic => {
            let cfg = SubsonicConfig::from_json(&provider.config).ok()?;
            Some(subsonic::stream_url(&cfg, secret?, &track.remote_id))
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
struct HttpMedia(Mutex<RangeReader>);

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

impl MediaOpener for AppOpener {
    fn open(&self, locator: &str) -> std::io::Result<Box<dyn MediaSource>> {
        if locator.starts_with("http://") || locator.starts_with("https://") {
            let r = self.client.reader(locator).map_err(std::io::Error::other)?;
            Ok(Box::new(HttpMedia(Mutex::new(r))))
        } else {
            Ok(Box::new(std::fs::File::open(Path::new(locator))?))
        }
    }
}
