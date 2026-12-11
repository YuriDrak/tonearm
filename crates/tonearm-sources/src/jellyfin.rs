//! Jellyfin and Emby (A01 §4.2–4.3). Both speak the same REST dialect with
//! small differences: the auth header name, and the item listing path.
//!
//! * Login with username/password (`AuthenticateByName`) or Jellyfin **Quick
//!   Connect**; only the resulting access token is stored.
//! * Libraries are the user's views with collection type `music` (or
//!   `audiobooks`); excluded libraries are skipped.
//! * Streams use `/Audio/{id}/stream?static=true` (original file) with the
//!   token in the query.

use crate::CancelFlag;
use crate::http::{Client, HttpError};
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport, iso8601_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use tonearm_core::model::{
    AlbumInput, ArtistCredit, ArtistRole, AudioFormat, MediaKind, Provider, TrackInput,
};
use tonearm_core::{LibraryId, ProviderId};
use tonearm_library::Database;

const PAGE: usize = 500;
const CLIENT: &str = "Tonearm";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flavor {
    #[default]
    Jellyfin,
    Emby,
}

/// Provider configuration. The access token lives in the secret store.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JellyfinConfig {
    pub flavor: Flavor,
    pub base_url: String,
    pub username: String,
    /// Filled in at login.
    pub user_id: String,
    /// Stable per installation; the server lists sessions by it.
    pub device_id: String,
    /// Library (view) ids that are never synced.
    pub excluded_libraries: Vec<String>,
    /// Ask the server to transcode (`mp3`); `None` plays the original file.
    /// For slow links (a tunnel, mobile data).
    pub transcode: Option<String>,
    pub max_bitrate_kbps: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
pub enum JellyfinError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("wrong username or password")]
    Auth,
    #[error("Quick Connect is disabled on this server")]
    QuickConnectDisabled,
    #[error("unexpected response: {0}")]
    Response(String),
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

fn map_http(e: HttpError) -> JellyfinError {
    match e.status() {
        Some(401) | Some(403) => JellyfinError::Auth,
        _ => JellyfinError::Http(e),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub product: String,
}

/// Result of a login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub token: String,
    pub user_id: String,
}

impl JellyfinConfig {
    pub fn from_json(v: &Value) -> Result<Self, JellyfinError> {
        let c: JellyfinConfig =
            serde_json::from_value(v.clone()).map_err(|e| JellyfinError::Config(e.to_string()))?;
        if c.base_url.trim().is_empty() {
            return Err(JellyfinError::Config("server URL is required".into()));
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

    fn device_id(&self) -> String {
        if self.device_id.is_empty() {
            "tonearm".into()
        } else {
            self.device_id.clone()
        }
    }

    /// The `MediaBrowser` authorization value, with the token when logged in.
    fn auth_value(&self, token: Option<&str>) -> String {
        let mut v = format!(
            "MediaBrowser Client=\"{CLIENT}\", Device=\"Tonearm\", DeviceId=\"{}\", Version=\"{}\"",
            self.device_id(),
            env!("CARGO_PKG_VERSION")
        );
        if let Some(t) = token {
            v.push_str(&format!(", Token=\"{t}\""));
        }
        v
    }

    fn header_name(&self) -> &'static str {
        match self.flavor {
            Flavor::Jellyfin => "Authorization",
            Flavor::Emby => "X-Emby-Authorization",
        }
    }

    fn get(&self, client: &Client, token: &str, path: &str) -> Result<Value, JellyfinError> {
        let auth = self.auth_value(Some(token));
        client
            .get_json(
                &format!("{}{path}", self.base()),
                &[(self.header_name(), &auth), ("X-Emby-Token", token)],
            )
            .map_err(map_http)
    }

    fn post(
        &self,
        client: &Client,
        token: Option<&str>,
        path: &str,
        body: &Value,
    ) -> Result<Value, JellyfinError> {
        let auth = self.auth_value(token);
        client
            .post_json(
                &format!("{}{path}", self.base()),
                &[(self.header_name(), &auth)],
                body,
            )
            .map_err(map_http)
    }
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Public server info (no auth).
pub fn server_info(client: &Client, cfg: &JellyfinConfig) -> Result<ServerInfo, JellyfinError> {
    let v: Value = client
        .get_json(&format!("{}/System/Info/Public", cfg.base()), &[])
        .map_err(map_http)?;
    Ok(ServerInfo {
        name: str_of(&v, "ServerName").unwrap_or_default(),
        version: str_of(&v, "Version").unwrap_or_default(),
        product: str_of(&v, "ProductName").unwrap_or_else(|| match cfg.flavor {
            Flavor::Jellyfin => "Jellyfin Server".into(),
            Flavor::Emby => "Emby Server".into(),
        }),
    })
}

fn login_result(v: &Value) -> Result<Login, JellyfinError> {
    let token =
        str_of(v, "AccessToken").ok_or_else(|| JellyfinError::Response("no AccessToken".into()))?;
    let user_id = v
        .pointer("/User/Id")
        .and_then(Value::as_str)
        .ok_or_else(|| JellyfinError::Response("no User.Id".into()))?
        .to_owned();
    Ok(Login { token, user_id })
}

/// Username/password login.
pub fn login(
    client: &Client,
    cfg: &JellyfinConfig,
    password: &str,
) -> Result<Login, JellyfinError> {
    let v = cfg.post(
        client,
        None,
        "/Users/AuthenticateByName",
        &json!({"Username": cfg.username, "Pw": password}),
    )?;
    login_result(&v)
}

/// A pending Quick Connect request: show `code` to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickConnect {
    pub code: String,
    pub secret: String,
}

/// Starts Quick Connect (Jellyfin only).
pub fn quick_connect_start(
    client: &Client,
    cfg: &JellyfinConfig,
) -> Result<QuickConnect, JellyfinError> {
    let enabled: Value = client
        .get_json(&format!("{}/QuickConnect/Enabled", cfg.base()), &[])
        .map_err(map_http)?;
    if enabled != Value::Bool(true) {
        return Err(JellyfinError::QuickConnectDisabled);
    }
    let v = cfg.post(client, None, "/QuickConnect/Initiate", &json!({}))?;
    Ok(QuickConnect {
        code: str_of(&v, "Code").ok_or_else(|| JellyfinError::Response("no Code".into()))?,
        secret: str_of(&v, "Secret").ok_or_else(|| JellyfinError::Response("no Secret".into()))?,
    })
}

/// Polls Quick Connect; returns the login once the user approved the code.
pub fn quick_connect_poll(
    client: &Client,
    cfg: &JellyfinConfig,
    qc: &QuickConnect,
) -> Result<Option<Login>, JellyfinError> {
    let auth = cfg.auth_value(None);
    let v: Value = client
        .get_json(
            &format!("{}/QuickConnect/Connect?Secret={}", cfg.base(), qc.secret),
            &[(cfg.header_name(), &auth)],
        )
        .map_err(map_http)?;
    if v.get("Authenticated").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    let v = cfg.post(
        client,
        None,
        "/Users/AuthenticateWithQuickConnect",
        &json!({"Secret": qc.secret}),
    )?;
    login_result(&v).map(Some)
}

/// A library (view) of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub id: String,
    pub name: String,
    pub kind: MediaKind,
}

pub fn views(
    client: &Client,
    cfg: &JellyfinConfig,
    token: &str,
) -> Result<Vec<View>, JellyfinError> {
    let v = cfg.get(client, token, &format!("/Users/{}/Views", cfg.user_id))?;
    Ok(v.get("Items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let kind = match i.get("CollectionType").and_then(Value::as_str)? {
                "music" => MediaKind::Music,
                "audiobooks" | "books" => MediaKind::Audiobook,
                _ => return None,
            };
            Some(View {
                id: str_of(i, "Id")?,
                name: str_of(i, "Name").unwrap_or_default(),
                kind,
            })
        })
        .collect())
}

fn names(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned).or_else(|| str_of(x, "Name")))
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Maps one `Audio` item.
pub fn item_to_track(
    provider: ProviderId,
    library: Option<LibraryId>,
    it: &Value,
) -> Option<TrackInput> {
    let id = str_of(it, "Id")?;
    let mut t = TrackInput::new(provider, id.clone(), str_of(it, "Name").unwrap_or(id));
    t.library_id = library;
    let mut artists = names(it, "ArtistItems");
    if artists.is_empty() {
        artists = names(it, "Artists");
    }
    t.artists = artists.into_iter().map(ArtistCredit::artist).collect();
    for c in names(it, "Composers") {
        t.artists.push(ArtistCredit {
            name: c,
            role: ArtistRole::Composer,
        });
    }
    t.genres = names(it, "Genres");
    let year = it
        .get("ProductionYear")
        .and_then(Value::as_i64)
        .map(|y| y as i32);
    t.year = year;
    if let Some(album) = str_of(it, "Album") {
        let mut album_artists = names(it, "AlbumArtists");
        if album_artists.is_empty()
            && let Some(a) = str_of(it, "AlbumArtist")
        {
            album_artists.push(a);
        }
        t.album = Some(AlbumInput {
            title: album,
            artists: album_artists,
            year,
            remote_id: str_of(it, "AlbumId"),
            // The album's image, or the track's own when the album has none.
            art_ref: str_of(it, "AlbumPrimaryImageTag")
                .and_then(|_| str_of(it, "AlbumId"))
                .or_else(|| {
                    it.pointer("/ImageTags/Primary")
                        .and_then(|_| str_of(it, "Id"))
                }),
            ..Default::default()
        });
    }
    t.track_no = it
        .get("IndexNumber")
        .and_then(Value::as_u64)
        .map(|x| x as u32);
    t.disc_no = it
        .get("ParentIndexNumber")
        .and_then(Value::as_u64)
        .map(|x| x as u32);
    t.duration_ms = it
        .get("RunTimeTicks")
        .and_then(Value::as_u64)
        .map(|x| x / 10_000);
    t.path = str_of(it, "Path");
    t.date_added = it
        .get("DateCreated")
        .and_then(Value::as_str)
        .and_then(iso8601_ms);
    let source = it.pointer("/MediaSources/0");
    t.size_bytes = source.and_then(|s| s.get("Size")).and_then(Value::as_u64);
    t.format = AudioFormat {
        container: str_of(it, "Container").map(|c| c.split(',').next().unwrap_or("").to_owned()),
        bitrate_kbps: source
            .and_then(|s| s.get("Bitrate"))
            .and_then(Value::as_u64)
            .map(|b| (b / 1000) as u32),
        ..Default::default()
    };
    t.mbid = it
        .pointer("/ProviderIds/MusicBrainzTrack")
        .and_then(Value::as_str)
        .map(str::to_owned);
    t.replay_gain.track_gain_db = it.get("NormalizationGain").and_then(Value::as_f64);
    Some(t)
}

const FIELDS: &str = "Genres,DateCreated,Path,ProviderIds,MediaSources,ArtistItems,AlbumArtists,Composers,AlbumPrimaryImageTag,ImageTags";

fn items_path(cfg: &JellyfinConfig, view: &str, start: usize) -> String {
    let q = format!(
        "ParentId={view}&IncludeItemTypes=Audio&Recursive=true&Fields={FIELDS}&SortBy=SortName&StartIndex={start}&Limit={PAGE}"
    );
    match cfg.flavor {
        Flavor::Jellyfin => format!("/Items?userId={}&{q}", cfg.user_id),
        Flavor::Emby => format!("/Users/{}/Items?{q}", cfg.user_id),
    }
}

pub fn sync(
    db: &Database,
    provider: &Provider,
    token: &str,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, JellyfinError> {
    let cfg = JellyfinConfig::from_json(&provider.config)?;
    if cfg.user_id.is_empty() {
        return Err(JellyfinError::Config("not logged in".into()));
    }
    let client = Client::default();
    let views: Vec<View> = views(&client, &cfg, token)?
        .into_iter()
        .filter(|v| !cfg.excluded_libraries.contains(&v.id))
        .collect();
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let mut cancelled = false;
    'views: for v in &views {
        let lib = db.upsert_library(provider.id, &v.id, &v.name, v.kind)?;
        let mut start = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'views;
            }
            let page = cfg.get(&client, token, &items_path(&cfg, &v.id, start))?;
            let items = page
                .get("Items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for it in &items {
                if let Some(t) = item_to_track(provider.id, Some(lib.id), it) {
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
                .get("TotalRecordCount")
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

/// Stream with the token in the query: the original file, or a transcode
/// when `cfg.transcode` is set (`/Audio/{id}/stream.{container}`).
pub fn stream_url(cfg: &JellyfinConfig, token: &str, id: &str) -> String {
    match &cfg.transcode {
        Some(codec) => {
            let kbps = cfg.max_bitrate_kbps.unwrap_or(192);
            format!(
                "{}/Audio/{id}/stream.{codec}?audioCodec={codec}&audioBitRate={}&static=false&api_key={token}",
                cfg.base(),
                kbps * 1000
            )
        }
        None => format!(
            "{}/Audio/{id}/stream?static=true&api_key={token}",
            cfg.base()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_urls_for_original_and_transcoded() {
        let mut cfg = JellyfinConfig {
            base_url: "http://jf:8096/".into(),
            ..JellyfinConfig::default()
        };
        assert_eq!(
            stream_url(&cfg, "tok", "it1"),
            "http://jf:8096/Audio/it1/stream?static=true&api_key=tok"
        );
        cfg.transcode = Some("mp3".into());
        cfg.max_bitrate_kbps = Some(128);
        assert_eq!(
            stream_url(&cfg, "tok", "it1"),
            "http://jf:8096/Audio/it1/stream.mp3?audioCodec=mp3&audioBitRate=128000&static=false&api_key=tok"
        );
    }
}
