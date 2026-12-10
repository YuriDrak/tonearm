//! Plex Media Server (A01 §4.4).
//!
//! * Auth: an `X-Plex-Token`, obtained through the plex.tv **PIN flow** (the
//!   user signs in in the browser; we never see the password) or pasted.
//! * Servers: plex.tv lists the account's servers and their connections.
//! * Sync: music sections (`type=artist`), tracks (`type=10`) paged with
//!   `X-Plex-Container-Start/Size`. Plex genres fall back from track to album.
//! * Streams: the media part URL with the token in the query.

use crate::CancelFlag;
use crate::http::{Client, HttpError};
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use tonearm_core::model::{AlbumInput, ArtistCredit, AudioFormat, MediaKind, Provider, TrackInput};
use tonearm_core::{LibraryId, ProviderId};
use tonearm_library::Database;

pub const PLEX_TV: &str = "https://plex.tv";
const PRODUCT: &str = "Tonearm";
const PAGE: usize = 500;

/// Provider configuration. The token lives in the secret store.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlexConfig {
    /// The server's URL (one of its connections).
    pub base_url: String,
    /// `X-Plex-Client-Identifier`, stable per installation.
    pub client_id: String,
    pub server_name: String,
    /// Section keys that are never synced.
    pub excluded_libraries: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum PlexError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("the Plex token was rejected")]
    Auth,
    #[error("unexpected response: {0}")]
    Response(String),
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

fn map_http(e: HttpError) -> PlexError {
    match e.status() {
        Some(401) | Some(403) => PlexError::Auth,
        _ => PlexError::Http(e),
    }
}

impl PlexConfig {
    pub fn from_json(v: &Value) -> Result<Self, PlexError> {
        let c: PlexConfig =
            serde_json::from_value(v.clone()).map_err(|e| PlexError::Config(e.to_string()))?;
        if c.base_url.trim().is_empty() {
            return Err(PlexError::Config("server URL is required".into()));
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
}

fn client_headers(client_id: &str) -> Vec<(&'static str, String)> {
    vec![
        ("X-Plex-Product", PRODUCT.to_owned()),
        (
            "X-Plex-Client-Identifier",
            if client_id.is_empty() {
                "tonearm".into()
            } else {
                client_id.to_owned()
            },
        ),
        ("X-Plex-Version", env!("CARGO_PKG_VERSION").to_owned()),
    ]
}

fn get(
    client: &Client,
    url: &str,
    client_id: &str,
    token: Option<&str>,
) -> Result<Value, PlexError> {
    let mut h = client_headers(client_id);
    if let Some(t) = token {
        h.push(("X-Plex-Token", t.to_owned()));
    }
    let refs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
    client.get_json(url, &refs).map_err(map_http)
}

// ---- plex.tv: PIN sign-in and server list ----------------------------------

/// A pending browser sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub id: u64,
    pub code: String,
}

impl Pin {
    /// The page the user opens to approve this app.
    pub fn auth_url(&self, client_id: &str) -> String {
        format!(
            "https://app.plex.tv/auth#?clientID={client_id}&code={}&context%5Bdevice%5D%5Bproduct%5D={PRODUCT}",
            self.code
        )
    }
}

/// Starts the PIN flow (`plex_tv` is [`PLEX_TV`] outside tests).
pub fn pin_start(client: &Client, plex_tv: &str, client_id: &str) -> Result<Pin, PlexError> {
    let h = client_headers(client_id);
    let refs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let v: Value = client
        .post_json(
            &format!("{plex_tv}/api/v2/pins?strong=true"),
            &refs,
            &json!({}),
        )
        .map_err(map_http)?;
    Ok(Pin {
        id: v
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| PlexError::Response("no pin id".into()))?,
        code: v
            .get("code")
            .and_then(Value::as_str)
            .ok_or_else(|| PlexError::Response("no pin code".into()))?
            .to_owned(),
    })
}

/// Polls the PIN; returns the token once the user approved it.
pub fn pin_poll(
    client: &Client,
    plex_tv: &str,
    client_id: &str,
    pin: &Pin,
) -> Result<Option<String>, PlexError> {
    let v = get(
        client,
        &format!("{plex_tv}/api/v2/pins/{}", pin.id),
        client_id,
        None,
    )?;
    Ok(v.get("authToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_owned))
}

/// A server of the account, with its connections (local ones first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexServer {
    pub name: String,
    pub machine_id: String,
    /// Token to use for this server (shared servers have their own).
    pub access_token: Option<String>,
    pub uris: Vec<String>,
}

pub fn servers(
    client: &Client,
    plex_tv: &str,
    client_id: &str,
    token: &str,
) -> Result<Vec<PlexServer>, PlexError> {
    let v = get(
        client,
        &format!("{plex_tv}/api/v2/resources?includeHttps=1"),
        client_id,
        Some(token),
    )?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter(|r| {
            r.get("provides")
                .and_then(Value::as_str)
                .is_some_and(|p| p.split(',').any(|x| x == "server"))
        })
        .map(|r| {
            let mut conns: Vec<&Value> = r
                .get("connections")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .collect();
            conns.sort_by_key(|c| c.get("local").and_then(Value::as_bool) != Some(true));
            PlexServer {
                name: r
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                machine_id: r
                    .get("clientIdentifier")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                access_token: r
                    .get("accessToken")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                uris: conns
                    .iter()
                    .filter_map(|c| c.get("uri").and_then(Value::as_str).map(str::to_owned))
                    .collect(),
            }
        })
        .collect())
}

// ---- server ------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub machine_id: String,
    pub version: String,
}

/// Checks the server and the token.
pub fn identity(client: &Client, cfg: &PlexConfig, token: &str) -> Result<ServerInfo, PlexError> {
    let v = get(
        client,
        &format!("{}/identity", cfg.base()),
        &cfg.client_id,
        None,
    )?;
    let mc = v.get("MediaContainer").cloned().unwrap_or_default();
    // /identity is public; the token is checked on the sections list.
    get(
        client,
        &format!("{}/library/sections", cfg.base()),
        &cfg.client_id,
        Some(token),
    )?;
    Ok(ServerInfo {
        machine_id: mc
            .get("machineIdentifier")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        version: mc
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

fn tags(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| t.get("tag").and_then(Value::as_str).map(str::to_owned))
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

fn u(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(|x| {
        x.as_u64()
            .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
    })
}

/// Maps one track `Metadata` entry. The part key goes into `path` (it is what streams).
pub fn track_to_input(
    provider: ProviderId,
    library: Option<LibraryId>,
    m: &Value,
) -> Option<TrackInput> {
    let id = s(m, "ratingKey").or_else(|| u(m, "ratingKey").map(|x| x.to_string()))?;
    let mut t = TrackInput::new(provider, id.clone(), s(m, "title").unwrap_or(id));
    t.library_id = library;
    let album_artist = s(m, "grandparentTitle");
    let artist = s(m, "originalTitle").or_else(|| album_artist.clone());
    t.artists = artist.into_iter().map(ArtistCredit::artist).collect();
    let mut genres = tags(m, "Genre");
    if genres.is_empty() {
        genres = tags(m, "ParentGenre");
    }
    t.genres = genres;
    let year = u(m, "parentYear")
        .or_else(|| u(m, "year"))
        .map(|y| y as i32);
    t.year = year;
    if let Some(album) = s(m, "parentTitle") {
        t.album = Some(AlbumInput {
            title: album,
            artists: album_artist.into_iter().collect(),
            year,
            remote_id: s(m, "parentRatingKey"),
            ..Default::default()
        });
    }
    t.track_no = u(m, "index").map(|x| x as u32);
    t.disc_no = u(m, "parentIndex").map(|x| x as u32);
    t.duration_ms = u(m, "duration");
    t.date_added = u(m, "addedAt").map(|x| x as i64 * 1000);
    let media = m.pointer("/Media/0");
    let part = m.pointer("/Media/0/Part/0");
    t.path = part.and_then(|p| s(p, "key"));
    t.size_bytes = part.and_then(|p| u(p, "size"));
    t.format = AudioFormat {
        container: media.and_then(|x| s(x, "container")),
        codec: media.and_then(|x| s(x, "audioCodec")),
        bitrate_kbps: media.and_then(|x| u(x, "bitrate")).map(|b| b as u32),
        channels: media.and_then(|x| u(x, "audioChannels")).map(|c| c as u8),
        ..Default::default()
    };
    t.path.is_some().then_some(t)
}

pub fn sync(
    db: &Database,
    provider: &Provider,
    token: &str,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, PlexError> {
    let cfg = PlexConfig::from_json(&provider.config)?;
    let client = Client::default();
    let sections = get(
        &client,
        &format!("{}/library/sections", cfg.base()),
        &cfg.client_id,
        Some(token),
    )?;
    let dirs: Vec<Value> = sections
        .pointer("/MediaContainer/Directory")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.get("type").and_then(Value::as_str) == Some("artist"))
        .filter(|d| s(d, "key").is_some_and(|k| !cfg.excluded_libraries.contains(&k)))
        .collect();
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let mut cancelled = false;
    'sections: for d in &dirs {
        let key = s(d, "key").unwrap_or_default();
        let lib = db.upsert_library(
            provider.id,
            &key,
            &s(d, "title").unwrap_or_default(),
            MediaKind::Music,
        )?;
        let mut start = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'sections;
            }
            let url = format!(
                "{}/library/sections/{key}/all?type=10&X-Plex-Container-Start={start}&X-Plex-Container-Size={PAGE}",
                cfg.base()
            );
            let page = get(&client, &url, &cfg.client_id, Some(token))?;
            let items = page
                .pointer("/MediaContainer/Metadata")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for m in &items {
                if let Some(t) = track_to_input(provider.id, Some(lib.id), m) {
                    ingest.add(t)?;
                }
            }
            let n = ingest.report().files_found;
            progress(Progress {
                phase: Phase::Reading,
                files_found: n,
                files_processed: n,
            });
            let total = page
                .pointer("/MediaContainer/totalSize")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            start += items.len();
            if items.is_empty() || start >= total {
                break;
            }
        }
    }
    Ok(ingest.finish(true, cancelled)?)
}

/// Stream URL for a track synced by [`sync`] (its part key is in `path`).
pub fn stream_url(cfg: &PlexConfig, token: &str, part_key: &str) -> String {
    let sep = if part_key.contains('?') { '&' } else { '?' };
    format!("{}{part_key}{sep}X-Plex-Token={token}", cfg.base())
}
