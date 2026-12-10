//! Subsonic / OpenSubsonic / Navidrome (A01 §4.1).
//!
//! * Auth: salted token (`t` = md5(password + salt), `s`), or legacy hex
//!   password (`p=enc:…`) for old servers, Ampache and LDAP accounts.
//! * Fast sync enumerates songs with `search3` and an empty query, per music
//!   folder. **Compatibility mode** walks `getAlbumList2` + `getAlbum` for
//!   servers that reject empty searches.
//! * OpenSubsonic fields (multiple artists and genres, contributors, BPM,
//!   comment, ReplayGain, MBIDs) are used when present.
//! * Streams use `download` (original file) or `stream` (optionally
//!   transcoded); the credentials travel in the query, as the API requires.

use crate::CancelFlag;
use crate::http::{Client, HttpError};
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport};
use md5::{Digest, Md5};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::Ordering;
use tonearm_core::model::{
    AlbumInput, ArtistCredit, ArtistRole, AudioFormat, MediaKind, Provider, ReplayGain, TrackInput,
};
use tonearm_core::{LibraryId, ProviderId};
use tonearm_library::Database;

/// Oldest API version we accept (A01 §4.1).
pub const MIN_API: (u32, u32) = (1, 13);
const API_VERSION: &str = "1.16.1";
const CLIENT: &str = "tonearm";
const PAGE: usize = 500;

/// Provider configuration (`provider.config`). The password lives in the secret store.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SubsonicConfig {
    pub base_url: String,
    pub username: String,
    /// Send the hex-encoded password instead of a salted token.
    pub legacy_auth: bool,
    /// Walk albums instead of an empty `search3` (slow; for strict servers).
    pub compatibility_mode: bool,
    /// Stream through `stream` instead of `download`.
    pub use_stream_endpoint: bool,
    /// Ask the server to transcode (`opus` or `mp3`); `None` plays the original file.
    pub transcode: Option<String>,
    pub max_bitrate_kbps: Option<u32>,
    /// Music folder ids to sync; empty = all.
    pub folders: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SubsonicError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("wrong username or password")]
    Auth,
    #[error("server API {0} is too old (needs 1.13 or later)")]
    TooOld(String),
    #[error("server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("unexpected response: {0}")]
    Response(String),
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

/// What `ping` tells about the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    /// `navidrome`, `gonic`, … when the server says so.
    pub server_type: Option<String>,
    pub server_version: Option<String>,
    pub api_version: String,
    pub open_subsonic: bool,
}

impl SubsonicConfig {
    pub fn from_json(v: &Value) -> Result<Self, SubsonicError> {
        let c: SubsonicConfig =
            serde_json::from_value(v.clone()).map_err(|e| SubsonicError::Config(e.to_string()))?;
        if c.base_url.trim().is_empty() || c.username.is_empty() {
            return Err(SubsonicError::Config(
                "server URL and username are required".into(),
            ));
        }
        Ok(c)
    }

    fn base(&self) -> String {
        let b = self.base_url.trim().trim_end_matches('/');
        let b = b.strip_suffix("/rest").unwrap_or(b);
        if b.contains("://") {
            b.to_owned()
        } else {
            format!("http://{b}")
        }
    }

    /// Authentication and protocol query parameters.
    fn auth(&self, password: &str) -> Vec<(&'static str, String)> {
        let mut q = vec![
            ("u", self.username.clone()),
            ("v", API_VERSION.to_owned()),
            ("c", CLIENT.to_owned()),
            ("f", "json".to_owned()),
        ];
        if self.legacy_auth {
            let hex: String = password.bytes().map(|b| format!("{b:02x}")).collect();
            q.push(("p", format!("enc:{hex}")));
        } else {
            let salt: String = rand::thread_rng()
                .sample_iter(&rand::distributions::Alphanumeric)
                .take(12)
                .map(char::from)
                .collect();
            let token = Md5::digest(format!("{password}{salt}").as_bytes());
            q.push(("t", token.iter().map(|b| format!("{b:02x}")).collect()));
            q.push(("s", salt));
        }
        q
    }

    /// Full URL of `endpoint` with auth and extra parameters.
    pub fn url(&self, password: &str, endpoint: &str, params: &[(&str, String)]) -> String {
        let mut u = url::Url::parse(&format!("{}/rest/{endpoint}", self.base()))
            .unwrap_or_else(|_| url::Url::parse("http://invalid/").expect("static"));
        {
            let mut q = u.query_pairs_mut();
            for (k, v) in self.auth(password) {
                q.append_pair(k, &v);
            }
            for (k, v) in params {
                q.append_pair(k, v);
            }
        }
        u.to_string()
    }
}

fn parse_version(v: &str) -> (u32, u32) {
    let mut it = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// Calls `endpoint` and returns the `subsonic-response` object.
fn call(
    client: &Client,
    cfg: &SubsonicConfig,
    password: &str,
    endpoint: &str,
    params: &[(&str, String)],
) -> Result<Value, SubsonicError> {
    let v: Value = client.get_json(&cfg.url(password, endpoint, params), &[])?;
    let r = v
        .get("subsonic-response")
        .cloned()
        .ok_or_else(|| SubsonicError::Response("missing subsonic-response".into()))?;
    if r.get("status").and_then(Value::as_str) == Some("ok") {
        return Ok(r);
    }
    let code = r
        .pointer("/error/code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let message = r
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Err(match code {
        40 | 41 | 44 => SubsonicError::Auth,
        30 => SubsonicError::TooOld(
            r.get("version")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_owned(),
        ),
        _ => SubsonicError::Server { code, message },
    })
}

/// Checks the connection and credentials.
pub fn ping(
    client: &Client,
    cfg: &SubsonicConfig,
    password: &str,
) -> Result<ServerInfo, SubsonicError> {
    let r = call(client, cfg, password, "ping.view", &[])?;
    let api = r
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0")
        .to_owned();
    if parse_version(&api) < MIN_API {
        return Err(SubsonicError::TooOld(api));
    }
    Ok(ServerInfo {
        server_type: r.get("type").and_then(Value::as_str).map(str::to_owned),
        server_version: r
            .get("serverVersion")
            .and_then(Value::as_str)
            .map(str::to_owned),
        api_version: api,
        open_subsonic: r
            .get("openSubsonic")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// A music folder (`getMusicFolders`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MusicFolder {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// Subsonic ids are strings on most servers but numbers on some.
fn id_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        other => other.to_string(),
    })
}

pub fn music_folders(
    client: &Client,
    cfg: &SubsonicConfig,
    password: &str,
) -> Result<Vec<MusicFolder>, SubsonicError> {
    let r = call(client, cfg, password, "getMusicFolders.view", &[])?;
    let list = r
        .pointer("/musicFolders/musicFolder")
        .cloned()
        .unwrap_or(Value::Array(vec![]));
    serde_json::from_value(list).map_err(|e| SubsonicError::Response(e.to_string()))
}

fn s(v: &Value, k: &str) -> Option<String> {
    match v.get(k)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn n(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}

fn names(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_owned))
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// ISO 8601 (`2024-05-01T10:20:30.123Z`) to ms since the epoch (UTC only; other offsets approximated).
fn iso_ms(t: &str) -> Option<i64> {
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let time = time.trim_end_matches('Z');
    let time = time.split(['+', '-']).next()?;
    let mut tp = time.split(':');
    let (h, mi) = (
        tp.next()?.parse::<i64>().ok()?,
        tp.next()?.parse::<i64>().ok()?,
    );
    let sec: f64 = tp.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    // Days from civil (Howard Hinnant).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + h * 3_600 + mi * 60) as f64 * 1000.0 + sec * 1000.0) as i64)
}

/// Maps one `Child` (song) to a track.
pub fn song_to_track(
    provider: ProviderId,
    library: Option<LibraryId>,
    song: &Value,
) -> Option<TrackInput> {
    let id = s(song, "id")?;
    let title = s(song, "title").unwrap_or_else(|| id.clone());
    let mut t = TrackInput::new(provider, id, title);
    t.library_id = library;

    // Artists: OpenSubsonic arrays first, then the plain string.
    let mut artists = names(song, "artists");
    if artists.is_empty()
        && let Some(a) = s(song, "artist")
    {
        artists.push(a);
    }
    t.artists = artists.into_iter().map(ArtistCredit::artist).collect();
    if let Some(contributors) = song.get("contributors").and_then(Value::as_array) {
        for c in contributors {
            let role = c.get("role").and_then(Value::as_str).unwrap_or("");
            let Some(name) = c.pointer("/artist/name").and_then(Value::as_str) else {
                continue;
            };
            let role = match role {
                "composer" => ArtistRole::Composer,
                "conductor" => ArtistRole::Conductor,
                "lyricist" => ArtistRole::Lyricist,
                "arranger" => ArtistRole::Arranger,
                "performer" => ArtistRole::Performer,
                "remixer" => ArtistRole::Remixer,
                "producer" => ArtistRole::Producer,
                _ => continue,
            };
            if !t.artists.iter().any(|a| a.role == role && a.name == name) {
                t.artists.push(ArtistCredit {
                    name: name.to_owned(),
                    role,
                });
            }
        }
    }
    let mut genres = names(song, "genres");
    if genres.is_empty()
        && let Some(g) = s(song, "genre")
    {
        genres.push(g);
    }
    t.genres = genres;

    let year = n(song, "year").map(|y| y as i32).filter(|y| *y > 0);
    t.year = year;
    if let Some(album) = s(song, "album") {
        let mut album_artists = names(song, "albumArtists");
        if album_artists.is_empty() {
            if let Some(a) = s(song, "displayAlbumArtist") {
                album_artists.push(a);
            } else if let Some(a) = t.artists.iter().find(|a| a.role == ArtistRole::Artist) {
                album_artists.push(a.name.clone());
            }
        }
        t.album = Some(AlbumInput {
            title: album,
            artists: album_artists,
            year,
            remote_id: s(song, "albumId"),
            discriminator: None,
            compilation: false,
            mbid: None,
        });
    }
    t.track_no = n(song, "track").map(|x| x as u32).filter(|x| *x > 0);
    t.disc_no = n(song, "discNumber").map(|x| x as u32).filter(|x| *x > 0);
    t.duration_ms = n(song, "duration").map(|d| (d * 1000.0) as u64);
    t.path = s(song, "path");
    t.size_bytes = n(song, "size").map(|x| x as u64);
    t.date_added = song.get("created").and_then(Value::as_str).and_then(iso_ms);
    t.format = AudioFormat {
        container: s(song, "suffix"),
        codec: s(song, "contentType"),
        bitrate_kbps: n(song, "bitRate").map(|x| x as u32),
        sample_rate: n(song, "samplingRate").map(|x| x as u32),
        bit_depth: n(song, "bitDepth").map(|x| x as u8),
        channels: n(song, "channelCount").map(|x| x as u8),
    };
    if let Some(rg) = song.get("replayGain") {
        t.replay_gain = ReplayGain {
            track_gain_db: n(rg, "trackGain"),
            track_peak: n(rg, "trackPeak"),
            album_gain_db: n(rg, "albumGain"),
            album_peak: n(rg, "albumPeak"),
        };
    }
    t.mbid = s(song, "musicBrainzId");
    t.bpm = n(song, "bpm").map(|x| x as f32).filter(|x| *x > 0.0);
    t.comment = s(song, "comment");
    t.explicit = song.get("explicitStatus").and_then(Value::as_str) == Some("explicit");
    // Skip videos and podcasts.
    match song.get("type").and_then(Value::as_str) {
        Some("music") | None => Some(t),
        Some(_) if song.get("isVideo").and_then(Value::as_bool) == Some(true) => None,
        Some(_) => Some(t),
    }
}

/// Syncs a Subsonic provider: libraries are the server's music folders.
pub fn sync(
    db: &Database,
    provider: &Provider,
    password: &str,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, SubsonicError> {
    let cfg = SubsonicConfig::from_json(&provider.config)?;
    let client = Client::default();
    ping(&client, &cfg, password)?;
    let folders: Vec<MusicFolder> = music_folders(&client, &cfg, password)?
        .into_iter()
        .filter(|f| cfg.folders.is_empty() || cfg.folders.contains(&f.id))
        .collect();
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let mut complete = true;
    let mut cancelled = false;
    'folders: for f in &folders {
        let name = if f.name.is_empty() {
            f.id.clone()
        } else {
            f.name.clone()
        };
        let lib = db.upsert_library(provider.id, &f.id, &name, MediaKind::Music)?;
        let push = |ingest: &mut Ingest<'_>, song: &Value| -> Result<(), SubsonicError> {
            if let Some(t) = song_to_track(provider.id, Some(lib.id), song) {
                ingest.add(t)?;
            }
            Ok(())
        };
        if cfg.compatibility_mode {
            let mut offset = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break 'folders;
                }
                let r = call(
                    &client,
                    &cfg,
                    password,
                    "getAlbumList2.view",
                    &[
                        ("type", "alphabeticalByName".into()),
                        ("size", PAGE.to_string()),
                        ("offset", offset.to_string()),
                        ("musicFolderId", f.id.clone()),
                    ],
                )?;
                let albums = r
                    .pointer("/albumList2/album")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for a in &albums {
                    let Some(aid) = s(a, "id") else { continue };
                    match call(
                        &client,
                        &cfg,
                        password,
                        "getAlbum.view",
                        &[("id", aid.clone())],
                    ) {
                        Ok(r) => {
                            for song in r
                                .pointer("/album/song")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                            {
                                push(&mut ingest, song)?;
                            }
                        }
                        Err(e) => {
                            complete = false;
                            ingest.fail(&aid, e.to_string());
                        }
                    }
                }
                progress(Progress {
                    phase: Phase::Reading,
                    files_found: ingest.report().files_found,
                    files_processed: ingest.report().files_found,
                });
                if albums.len() < PAGE {
                    break;
                }
                offset += albums.len();
            }
        } else {
            let mut offset = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break 'folders;
                }
                let r = call(
                    &client,
                    &cfg,
                    password,
                    "search3.view",
                    &[
                        ("query", String::new()),
                        ("songCount", PAGE.to_string()),
                        ("songOffset", offset.to_string()),
                        ("artistCount", "0".into()),
                        ("albumCount", "0".into()),
                        ("musicFolderId", f.id.clone()),
                    ],
                )?;
                let songs = r
                    .pointer("/searchResult3/song")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for song in &songs {
                    push(&mut ingest, song)?;
                }
                progress(Progress {
                    phase: Phase::Reading,
                    files_found: ingest.report().files_found,
                    files_processed: ingest.report().files_found,
                });
                if songs.len() < PAGE {
                    break;
                }
                offset += songs.len();
            }
        }
    }
    progress(Progress {
        phase: Phase::Finished,
        files_found: ingest.report().files_found,
        files_processed: ingest.report().files_found,
    });
    Ok(ingest.finish(complete, cancelled)?)
}

/// URL that streams song `id`, with the credentials in the query.
pub fn stream_url(cfg: &SubsonicConfig, password: &str, id: &str) -> String {
    let use_stream = cfg.use_stream_endpoint || cfg.transcode.is_some();
    if use_stream {
        let mut p = vec![("id", id.to_owned())];
        match &cfg.transcode {
            Some(fmt) => {
                p.push(("format", fmt.clone()));
                if let Some(b) = cfg.max_bitrate_kbps {
                    p.push(("maxBitRate", b.to_string()));
                }
            }
            None => p.push(("format", "raw".into())),
        }
        cfg.url(password, "stream.view", &p)
    } else {
        cfg.url(password, "download.view", &[("id", id.to_owned())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_auth_and_urls() {
        let cfg = SubsonicConfig {
            base_url: "music.example:4533/".into(),
            username: "ann".into(),
            ..Default::default()
        };
        let u = url::Url::parse(&cfg.url("sesame", "ping.view", &[])).unwrap();
        assert_eq!(
            u.as_str().split('?').next().unwrap(),
            "http://music.example:4533/rest/ping.view"
        );
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        let expect: String = Md5::digest(format!("sesame{}", q["s"]).as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(q["t"], expect);
        assert_eq!((q["u"].as_str(), q["f"].as_str()), ("ann", "json"));
        assert!(!q.contains_key("p"));

        let legacy = SubsonicConfig {
            legacy_auth: true,
            ..cfg.clone()
        };
        let q: std::collections::HashMap<_, _> =
            url::Url::parse(&legacy.url("pw", "ping.view", &[]))
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
        assert_eq!(q["p"], "enc:7077");

        assert!(stream_url(&cfg, "x", "42").contains("/rest/download.view?"));
        let t = SubsonicConfig {
            transcode: Some("opus".into()),
            max_bitrate_kbps: Some(128),
            ..cfg
        };
        let su = stream_url(&t, "x", "42");
        assert!(
            su.contains("/rest/stream.view?")
                && su.contains("format=opus")
                && su.contains("maxBitRate=128")
        );
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_ms("2024-02-29T12:00:00.500Z"), Some(1_709_208_000_500));
    }

    #[test]
    fn maps_open_subsonic_songs() {
        let song = serde_json::json!({
            "id": "s1", "title": "Song", "album": "Album", "albumId": "al1", "artist": "A feat. B",
            "artists": [{"id": "1", "name": "A"}, {"id": "2", "name": "B"}],
            "albumArtists": [{"id": "1", "name": "A"}],
            "contributors": [{"role": "composer", "artist": {"id": "3", "name": "C"}}],
            "genres": [{"name": "Rock"}, {"name": "Pop"}], "genre": "Rock",
            "track": 3, "discNumber": 1, "year": 2001, "duration": 215, "size": 1234,
            "suffix": "flac", "contentType": "audio/flac", "bitRate": 900, "path": "A/Album/03.flac",
            "created": "2024-01-01T00:00:00Z", "bpm": 120, "comment": "hi", "musicBrainzId": "mb",
            "replayGain": {"trackGain": -6.5, "albumGain": -7.0}, "type": "music"
        });
        let t = song_to_track(ProviderId(1), None, &song).unwrap();
        let artists: Vec<_> = t
            .artists
            .iter()
            .map(|a| (a.name.as_str(), a.role))
            .collect();
        assert_eq!(
            artists,
            [
                ("A", ArtistRole::Artist),
                ("B", ArtistRole::Artist),
                ("C", ArtistRole::Composer)
            ]
        );
        assert_eq!(t.genres, ["Rock", "Pop"]);
        assert_eq!(t.album.as_ref().unwrap().artists, ["A"]);
        assert_eq!(t.album.as_ref().unwrap().remote_id.as_deref(), Some("al1"));
        assert_eq!(
            (t.track_no, t.disc_no, t.year, t.duration_ms),
            (Some(3), Some(1), Some(2001), Some(215_000))
        );
        assert_eq!(t.replay_gain.track_gain_db, Some(-6.5));
        assert_eq!(t.bpm, Some(120.0));

        // Plain Subsonic: one artist string, one genre.
        let plain = serde_json::json!({"id": 7, "title": "T", "artist": "X", "genre": "Jazz", "album": "Y"});
        let t = song_to_track(ProviderId(1), None, &plain).unwrap();
        assert_eq!(t.remote_id, "7");
        assert_eq!(t.artists[0].name, "X");
        assert_eq!(t.album.unwrap().artists, ["X"]);
    }
}
