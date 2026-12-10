//! Audiobookshelf (A01 §4.6): book libraries become audiobook libraries,
//! books become albums (by their authors), and each audio file is a track.

use crate::CancelFlag;
use crate::http::{Client, HttpError};
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use tonearm_core::model::{
    AlbumInput, ArtistCredit, ArtistRole, AudioFormat, MediaKind, Provider, TrackInput,
};
use tonearm_core::{LibraryId, ProviderId};
use tonearm_library::Database;

const PAGE: usize = 100;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AbsConfig {
    pub base_url: String,
    pub username: String,
    pub excluded_libraries: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum AbsError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("wrong username or password")]
    Auth,
    #[error("unexpected response: {0}")]
    Response(String),
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

fn map_http(e: HttpError) -> AbsError {
    match e.status() {
        Some(401) | Some(403) => AbsError::Auth,
        _ => AbsError::Http(e),
    }
}

impl AbsConfig {
    pub fn from_json(v: &Value) -> Result<Self, AbsError> {
        let c: AbsConfig =
            serde_json::from_value(v.clone()).map_err(|e| AbsError::Config(e.to_string()))?;
        if c.base_url.trim().is_empty() {
            return Err(AbsError::Config("server URL is required".into()));
        }
        Ok(c)
    }

    pub fn base(&self) -> String {
        let b = self.base_url.trim().trim_end_matches('/');
        if b.contains("://") {
            b.to_owned()
        } else {
            format!("http://{b}")
        }
    }

    fn get(&self, client: &Client, token: &str, path: &str) -> Result<Value, AbsError> {
        let auth = format!("Bearer {token}");
        client
            .get_json(
                &format!("{}{path}", self.base()),
                &[("Authorization", &auth)],
            )
            .map_err(map_http)
    }
}

/// Logs in; returns the API token.
pub fn login(client: &Client, cfg: &AbsConfig, password: &str) -> Result<String, AbsError> {
    let v: Value = client
        .post_json(
            &format!("{}/login", cfg.base()),
            &[],
            &json!({"username": cfg.username, "password": password}),
        )
        .map_err(map_http)?;
    v.pointer("/user/accessToken")
        .or_else(|| v.pointer("/user/token"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| AbsError::Response("no token in the login response".into()))
}

/// The server version (`/status` is public).
pub fn status(client: &Client, cfg: &AbsConfig) -> Result<String, AbsError> {
    let v: Value = client
        .get_json(&format!("{}/status", cfg.base()), &[])
        .map_err(map_http)?;
    Ok(v.get("serverVersion")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned())
}

fn s(v: &Value, p: &str) -> Option<String> {
    v.pointer(p)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
}

/// Tracks of one library item (a book): one per audio file.
pub fn item_tracks(
    provider: ProviderId,
    library: Option<LibraryId>,
    item: &Value,
) -> Vec<TrackInput> {
    let Some(item_id) = s(item, "/id") else {
        return Vec::new();
    };
    let md = item.pointer("/media/metadata").cloned().unwrap_or_default();
    let book = s(&md, "/title").unwrap_or_else(|| item_id.clone());
    let mut authors: Vec<String> = md
        .get("authors")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| s(x, "/name")).collect())
        .unwrap_or_default();
    if authors.is_empty()
        && let Some(a) = s(&md, "/authorName")
    {
        authors = a.split(", ").map(str::to_owned).collect();
    }
    let narrators: Vec<String> = md
        .get("narrators")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let genres: Vec<String> = md
        .get("genres")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let year = s(&md, "/publishedYear").and_then(|y| y.parse().ok());
    let added = item.get("addedAt").and_then(Value::as_i64);
    let files = item
        .pointer("/media/audioFiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let n = files.len();
    files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let ino = s(f, "/ino")?;
            let title = if n == 1 {
                book.clone()
            } else {
                s(f, "/metaTags/tagTitle").unwrap_or_else(|| format!("{book} – part {}", i + 1))
            };
            let mut t = TrackInput::new(provider, format!("{item_id}/{ino}"), title);
            t.library_id = library;
            t.artists = authors.iter().cloned().map(ArtistCredit::artist).collect();
            for nname in &narrators {
                t.artists.push(ArtistCredit {
                    name: nname.clone(),
                    role: ArtistRole::Performer,
                });
            }
            t.genres = genres.clone();
            t.year = year;
            t.album = Some(AlbumInput {
                title: book.clone(),
                artists: authors.clone(),
                year,
                remote_id: Some(item_id.clone()),
                ..Default::default()
            });
            t.track_no = f
                .get("index")
                .and_then(Value::as_u64)
                .map(|x| x as u32)
                .or(Some(i as u32 + 1));
            t.duration_ms = f
                .get("duration")
                .and_then(Value::as_f64)
                .map(|d| (d * 1000.0) as u64);
            t.size_bytes = f.pointer("/metadata/size").and_then(Value::as_u64);
            t.path = s(f, "/metadata/path").or_else(|| s(f, "/metadata/filename"));
            t.date_added = added;
            t.format = AudioFormat {
                container: s(f, "/metadata/ext").map(|e| e.trim_start_matches('.').to_owned()),
                codec: s(f, "/codec"),
                bitrate_kbps: f
                    .get("bitRate")
                    .and_then(Value::as_u64)
                    .map(|b| (b / 1000) as u32),
                ..Default::default()
            };
            Some(t)
        })
        .collect()
}

pub fn sync(
    db: &Database,
    provider: &Provider,
    token: &str,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, AbsError> {
    let cfg = AbsConfig::from_json(&provider.config)?;
    let client = Client::default();
    let libs = cfg.get(&client, token, "/api/libraries")?;
    let libs: Vec<Value> = libs
        .get("libraries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.get("mediaType").and_then(Value::as_str) == Some("book"))
        .filter(|l| s(l, "/id").is_some_and(|id| !cfg.excluded_libraries.contains(&id)))
        .collect();
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let mut cancelled = false;
    'libs: for l in &libs {
        let id = s(l, "/id").unwrap_or_default();
        let lib = db.upsert_library(
            provider.id,
            &id,
            &s(l, "/name").unwrap_or_default(),
            MediaKind::Audiobook,
        )?;
        let mut page = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'libs;
            }
            let v = cfg.get(
                &client,
                token,
                &format!("/api/libraries/{id}/items?limit={PAGE}&page={page}&minified=0"),
            )?;
            let results = v
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for item in &results {
                for t in item_tracks(provider.id, Some(lib.id), item) {
                    ingest.add(t)?;
                }
            }
            let n = ingest.report().files_found;
            progress(Progress {
                phase: Phase::Reading,
                files_found: n,
                files_processed: n,
            });
            let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            page += 1;
            if results.is_empty() || page * PAGE >= total {
                break;
            }
        }
    }
    Ok(ingest.finish(true, cancelled)?)
}

/// Stream URL for a track id `item/ino`.
pub fn stream_url(cfg: &AbsConfig, token: &str, remote_id: &str) -> Option<String> {
    let (item, ino) = remote_id.split_once('/')?;
    Some(format!(
        "{}/api/items/{item}/file/{ino}?token={token}",
        cfg.base()
    ))
}

/// Sends the listening position of a book (best effort).
pub fn report_progress(
    client: &Client,
    cfg: &AbsConfig,
    token: &str,
    item: &str,
    current_s: f64,
    duration_s: f64,
) -> Result<(), AbsError> {
    let auth = format!("Bearer {token}");
    let body = json!({"currentTime": current_s, "duration": duration_s, "progress": if duration_s > 0.0 { current_s / duration_s } else { 0.0 }});
    let (status, _) = client.request_text(
        "PATCH",
        &format!("{}/api/me/progress/{item}", cfg.base()),
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        Some(&body.to_string()),
    )?;
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(AbsError::Auth),
        s => Err(AbsError::Http(HttpError::Status(s))),
    }
}
