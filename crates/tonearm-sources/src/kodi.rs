//! Kodi (A01 §4.5): the music library through JSON-RPC over HTTP (Kodi 19+),
//! files streamed through `/vfs/` with optional HTTP Basic auth.

use crate::CancelFlag;
use crate::http::{Client, HttpError, with_userinfo};
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use tonearm_core::model::{AlbumInput, ArtistCredit, AudioFormat, MediaKind, Provider, TrackInput};
use tonearm_core::{LibraryId, ProviderId};
use tonearm_library::Database;

/// Kodi 19 (Matrix) ships JSON-RPC API 12.
pub const MIN_API_MAJOR: u64 = 12;
const PAGE: usize = 500;
const PROPERTIES: &[&str] = &[
    "title",
    "artist",
    "albumartist",
    "album",
    "albumid",
    "track",
    "disc",
    "duration",
    "year",
    "genre",
    "file",
    "dateadded",
    "musicbrainztrackid",
    "comment",
    "bpm",
    "samplerate",
    "bitrate",
    "channels",
];

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KodiConfig {
    /// `http://host:8080`.
    pub base_url: String,
    /// Web server login (optional in Kodi, but recommended).
    pub username: String,
}

#[derive(Debug, thiserror::Error)]
pub enum KodiError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("wrong username or password")]
    Auth,
    #[error("Kodi is too old (JSON-RPC {0}; needs Kodi 19 or later)")]
    TooOld(u64),
    #[error("JSON-RPC error: {0}")]
    Rpc(String),
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

impl KodiConfig {
    pub fn from_json(v: &Value) -> Result<Self, KodiError> {
        let c: KodiConfig =
            serde_json::from_value(v.clone()).map_err(|e| KodiError::Config(e.to_string()))?;
        if c.base_url.trim().is_empty() {
            return Err(KodiError::Config("server URL is required".into()));
        }
        Ok(c)
    }

    fn base(&self, password: Option<&str>) -> Result<String, KodiError> {
        let b = self.base_url.trim().trim_end_matches('/');
        let b = if b.contains("://") {
            b.to_owned()
        } else {
            format!("http://{b}")
        };
        match password {
            Some(p) if !self.username.is_empty() => Ok(with_userinfo(&b, &self.username, p)?
                .trim_end_matches('/')
                .to_owned()),
            _ => Ok(b),
        }
    }
}

fn rpc(
    client: &Client,
    cfg: &KodiConfig,
    password: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Value, KodiError> {
    let url = format!("{}/jsonrpc", cfg.base(password)?);
    let v: Value = client
        .post_json(
            &url,
            &[],
            &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
        )
        .map_err(|e| match e.status() {
            Some(401) => KodiError::Auth,
            _ => KodiError::Http(e),
        })?;
    if let Some(err) = v.get("error") {
        return Err(KodiError::Rpc(
            err.get("message")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_owned(),
        ));
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

/// Checks the connection; returns the JSON-RPC version string.
pub fn version(
    client: &Client,
    cfg: &KodiConfig,
    password: Option<&str>,
) -> Result<String, KodiError> {
    let r = rpc(client, cfg, password, "JSONRPC.Version", json!({}))?;
    let major = r
        .pointer("/version/major")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if major < MIN_API_MAJOR {
        return Err(KodiError::TooOld(major));
    }
    let minor = r
        .pointer("/version/minor")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Ok(format!("{major}.{minor}"))
}

fn list(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
}

fn n(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64).filter(|x| *x > 0)
}

/// `YYYY-MM-DD HH:MM:SS` (local time; treated as UTC).
fn kodi_date(d: &str) -> Option<i64> {
    crate::sync::iso8601_ms(&d.replacen(' ', "T", 1))
}

pub fn song_to_track(
    provider: ProviderId,
    library: Option<LibraryId>,
    song: &Value,
) -> Option<TrackInput> {
    let id = song.get("songid").and_then(Value::as_u64)?.to_string();
    let mut t = TrackInput::new(
        provider,
        id.clone(),
        s(song, "title").or_else(|| s(song, "label")).unwrap_or(id),
    );
    t.library_id = library;
    t.artists = list(song, "artist")
        .into_iter()
        .map(ArtistCredit::artist)
        .collect();
    t.genres = list(song, "genre");
    let year = n(song, "year").map(|y| y as i32);
    t.year = year;
    if let Some(album) = s(song, "album") {
        t.album = Some(AlbumInput {
            title: album,
            artists: list(song, "albumartist"),
            year,
            remote_id: n(song, "albumid").map(|x| x.to_string()),
            ..Default::default()
        });
    }
    t.track_no = n(song, "track").map(|x| x as u32);
    t.disc_no = n(song, "disc").map(|x| x as u32);
    t.duration_ms = n(song, "duration").map(|x| x * 1000);
    t.path = s(song, "file");
    t.date_added = s(song, "dateadded").and_then(|d| kodi_date(&d));
    t.mbid = s(song, "musicbrainztrackid");
    t.comment = s(song, "comment");
    t.bpm = n(song, "bpm").map(|b| b as f32);
    t.format = AudioFormat {
        container: t
            .path
            .as_deref()
            .and_then(|p| p.rsplit('.').next())
            .map(str::to_lowercase),
        sample_rate: n(song, "samplerate").map(|x| x as u32),
        bitrate_kbps: n(song, "bitrate").map(|x| x as u32),
        channels: n(song, "channels").map(|x| x as u8),
        ..Default::default()
    };
    t.path.is_some().then_some(t)
}

pub fn sync(
    db: &Database,
    provider: &Provider,
    password: Option<&str>,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, KodiError> {
    let cfg = KodiConfig::from_json(&provider.config)?;
    let client = Client::default();
    version(&client, &cfg, password)?;
    let lib = db.upsert_library(provider.id, "music", "Music", MediaKind::Music)?;
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let mut start = 0;
    let mut cancelled = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let r = rpc(
            &client,
            &cfg,
            password,
            "AudioLibrary.GetSongs",
            json!({
                "properties": PROPERTIES,
                "limits": {"start": start, "end": start + PAGE},
                "sort": {"method": "track", "order": "ascending"}
            }),
        )?;
        let songs = r
            .get("songs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for song in &songs {
            if let Some(t) = song_to_track(provider.id, Some(lib.id), song) {
                ingest.add(t)?;
            }
        }
        let n = ingest.report().files_found;
        progress(Progress {
            phase: Phase::Reading,
            files_found: n,
            files_processed: n,
        });
        let total = r
            .pointer("/limits/total")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        start += songs.len();
        if songs.is_empty() || start >= total {
            break;
        }
    }
    Ok(ingest.finish(true, cancelled)?)
}

/// The `/vfs/` URL of a library file, with Basic credentials in the userinfo.
pub fn stream_url(cfg: &KodiConfig, password: Option<&str>, file: &str) -> Option<String> {
    let encoded: String = url::form_urlencoded::byte_serialize(file.as_bytes()).collect();
    Some(format!(
        "{}/vfs/{}",
        cfg.base(password).ok()?,
        encoded.replace('+', "%20")
    ))
}
