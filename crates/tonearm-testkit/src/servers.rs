//! In-process fake media servers for provider tests. Each implements the
//! subset of a public API that the provider uses, serves real (generated)
//! audio files with HTTP Range support, and records the requests it saw.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// One song a fake server knows about.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeSong {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    pub track: u32,
    pub duration_s: u32,
    pub folder: String,
    pub file: PathBuf,
}

/// A running HTTP server; stops when dropped.
/// Client port and `Range` header of each request.
pub type PeerLog = Arc<Mutex<Vec<(u16, Option<String>)>>>;

pub struct HttpFake {
    pub base_url: String,
    server: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
    /// Request paths (with query) in arrival order.
    pub requests: Arc<Mutex<Vec<String>>>,
    /// Client port and `Range` header of each request, in arrival order: a
    /// new port is a new connection.
    pub peers: PeerLog,
    /// Bytes per second for file and byte bodies (0 = unlimited). The server
    /// answers one request at a time, like a saturated home link.
    rate: Arc<std::sync::atomic::AtomicU64>,
}

/// A body that trickles out at a fixed rate.
struct Throttled {
    data: std::io::Cursor<Vec<u8>>,
    rate: u64,
}

impl Read for Throttled {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let piece = (self.rate / 50).max(1) as usize;
        let take = out.len().min(piece);
        let n = self.data.read(&mut out[..take])?;
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(
                n as f64 / self.rate as f64,
            ));
        }
        Ok(n)
    }
}

impl std::fmt::Debug for HttpFake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpFake")
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl Drop for HttpFake {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A response from a fake handler.
#[derive(Debug)]
pub enum Reply {
    Json(u16, Value),
    Text(u16, String, &'static str),
    Bytes(Vec<u8>, &'static str),
    File(PathBuf),
}

impl HttpFake {
    /// Serves `handler` on 127.0.0.1 (random port), one request at a time
    /// (a saturated home link: a second request waits for the first body).
    pub fn start<F>(handler: F) -> HttpFake
    where
        F: Fn(&str, &str, &HashMap<String, String>, &HashMap<String, String>, &str) -> Reply
            + Send
            + Sync
            + 'static,
    {
        Self::start_with(handler, false)
    }

    /// Like [`HttpFake::start`], but bodies are sent concurrently, as real
    /// servers (Navidrome, Jellyfin, a reverse proxy) do.
    pub fn start_concurrent<F>(handler: F) -> HttpFake
    where
        F: Fn(&str, &str, &HashMap<String, String>, &HashMap<String, String>, &str) -> Reply
            + Send
            + Sync
            + 'static,
    {
        Self::start_with(handler, true)
    }

    fn start_with<F>(handler: F, concurrent: bool) -> HttpFake
    where
        F: Fn(&str, &str, &HashMap<String, String>, &HashMap<String, String>, &str) -> Reply
            + Send
            + Sync
            + 'static,
    {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").expect("bind fake server"));
        let base_url = format!(
            "http://{}",
            server.server_addr().to_ip().expect("ip address")
        );
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let rate: Arc<std::sync::atomic::AtomicU64> = Arc::default();
        let peers: PeerLog = Arc::default();
        let (srv, log, rate2, peers2) = (
            server.clone(),
            requests.clone(),
            rate.clone(),
            peers.clone(),
        );
        let handler = Arc::new(handler);
        let thread = std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let url = req.url().to_owned();
                log.lock().unwrap().push(format!("{} {url}", req.method()));
                let (path, query) = url.split_once('?').unwrap_or((&url, ""));
                let q: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
                    .into_owned()
                    .collect();
                let headers: HashMap<String, String> = req
                    .headers()
                    .iter()
                    .map(|h| {
                        (
                            h.field.as_str().as_str().to_ascii_lowercase(),
                            h.value.as_str().to_owned(),
                        )
                    })
                    .collect();
                peers2.lock().unwrap().push((
                    req.remote_addr().map_or(0, |a| a.port()),
                    headers.get("range").cloned(),
                ));
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let reply = handler(req.method().as_str(), path, &q, &headers, &body);
                let bps = rate2.load(std::sync::atomic::Ordering::Relaxed);
                let range = headers.get("range").cloned();
                if concurrent {
                    std::thread::spawn(move || {
                        let _ = respond(req, reply, range.as_deref(), bps);
                    });
                } else {
                    let _ = respond(req, reply, range.as_deref(), bps);
                }
            }
        });
        HttpFake {
            base_url,
            server,
            thread: Some(thread),
            requests,
            peers,
            rate,
        }
    }

    /// Limits file and byte bodies to `bytes_per_sec` (0 = unlimited).
    pub fn set_rate(&self, bytes_per_sec: u64) {
        self.rate
            .store(bytes_per_sec, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn request_count(&self, needle: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.contains(needle))
            .count()
    }
}

fn header(k: &str, v: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
}

fn data_response(data: Vec<u8>, rate: u64) -> tiny_http::Response<Box<dyn Read + Send>> {
    let len = data.len();
    let body: Box<dyn Read + Send> = if rate == 0 {
        Box::new(std::io::Cursor::new(data))
    } else {
        Box::new(Throttled {
            data: std::io::Cursor::new(data),
            rate,
        })
    };
    tiny_http::Response::new(200.into(), Vec::new(), body, Some(len), None)
}

fn respond(
    req: tiny_http::Request,
    reply: Reply,
    range: Option<&str>,
    rate: u64,
) -> std::io::Result<()> {
    match reply {
        Reply::Json(code, v) => req.respond(
            tiny_http::Response::from_string(v.to_string())
                .with_status_code(code)
                .with_header(header("Content-Type", "application/json")),
        ),
        Reply::Bytes(b, ct) => {
            req.respond(data_response(b, rate).with_header(header("Content-Type", ct)))
        }
        Reply::Text(code, t, ct) => req.respond(
            tiny_http::Response::from_string(t)
                .with_status_code(code)
                .with_header(header("Content-Type", ct)),
        ),
        Reply::File(path) => {
            let Ok(mut f) = std::fs::File::open(&path) else {
                return req.respond(tiny_http::Response::empty(404));
            };
            let len = f.metadata()?.len();
            let ct = match path.extension().and_then(|e| e.to_str()) {
                Some("flac") => "audio/flac",
                Some("wav") => "audio/wav",
                _ => "application/octet-stream",
            };
            let parsed = range.and_then(|r| r.strip_prefix("bytes=")).and_then(|r| {
                let (a, b) = r.split_once('-')?;
                let a: u64 = a.parse().ok()?;
                let b: u64 = if b.is_empty() {
                    len - 1
                } else {
                    b.parse::<u64>().ok()?.min(len - 1)
                };
                (a <= b && a < len).then_some((a, b))
            });
            match parsed {
                Some((a, b)) => {
                    f.seek(SeekFrom::Start(a))?;
                    let mut buf = vec![0; (b - a + 1) as usize];
                    f.read_exact(&mut buf)?;
                    req.respond(
                        data_response(buf, rate)
                            .with_status_code(206)
                            .with_header(header("Content-Type", ct))
                            .with_header(header("Accept-Ranges", "bytes"))
                            .with_header(header("Content-Range", &format!("bytes {a}-{b}/{len}"))),
                    )
                }
                None => {
                    let mut buf = Vec::new();
                    f.read_to_end(&mut buf)?;
                    req.respond(
                        data_response(buf, rate)
                            .with_header(header("Content-Type", ct))
                            .with_header(header("Accept-Ranges", "bytes")),
                    )
                }
            }
        }
    }
}

// ---- Subsonic --------------------------------------------------------------

/// Behaviour switches for the fake Subsonic server.
#[derive(Debug, Clone, Default)]
pub struct SubsonicFakeOptions {
    /// Reject `search3` with an empty query (like Airsonic): needs compatibility mode.
    pub strict_search: bool,
    /// Advertise this API version (default 1.16.1).
    pub api_version: Option<String>,
    /// Only accept legacy `p=` auth (LDAP accounts).
    pub legacy_only: bool,
}

fn subsonic_ok(extra: Value, api: &str) -> Reply {
    let mut r = json!({"status": "ok", "version": api, "type": "fakesonic", "serverVersion": "0.1", "openSubsonic": true});
    if let (Value::Object(m), Value::Object(e)) = (&mut r, extra) {
        m.extend(e);
    }
    Reply::Json(200, json!({ "subsonic-response": r }))
}

fn subsonic_err(code: i64, msg: &str, api: &str) -> Reply {
    Reply::Json(
        200,
        json!({"subsonic-response": {"status": "failed", "version": api, "error": {"code": code, "message": msg}}}),
    )
}

fn song_json(s: &FakeSong) -> Value {
    json!({
        "id": s.id, "parent": s.album_id, "isDir": false, "title": s.title, "album": s.album,
        "albumId": s.album_id, "artist": s.artist, "artists": [{"id": format!("ar-{}", s.artist), "name": s.artist}],
        "albumArtists": [{"id": format!("ar-{}", s.artist), "name": s.artist}],
        "track": s.track, "year": 2020, "genre": "Test", "genres": [{"name": "Test"}],
        "duration": s.duration_s, "suffix": "flac", "contentType": "audio/flac",
        "path": format!("{}/{}/{:02}.flac", s.artist, s.album, s.track), "type": "music",
        "coverArt": format!("al-{}", s.album_id),
        "created": "2024-01-01T00:00:00Z"
    })
}

/// A Subsonic/OpenSubsonic server over `songs`, accepting `user`/`password`.
pub fn subsonic(
    songs: Vec<FakeSong>,
    user: &str,
    password: &str,
    opts: SubsonicFakeOptions,
) -> HttpFake {
    let (user, password) = (user.to_owned(), password.to_owned());
    let api = opts.api_version.clone().unwrap_or_else(|| "1.16.1".into());
    HttpFake::start(move |_m, path, q, _h, _b| {
        let Some(ep) = path.strip_prefix("/rest/") else {
            return Reply::Json(404, json!({}));
        };
        let ep = ep.trim_end_matches(".view");
        let authed = q.get("u") == Some(&user)
            && match (q.get("t"), q.get("s"), q.get("p")) {
                (Some(t), Some(s), _) if !opts.legacy_only => {
                    use md5::Digest;
                    let want: String = md5::Md5::digest(format!("{password}{s}").as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    *t == want
                }
                (_, _, Some(p)) => {
                    let hex: String = password.bytes().map(|b| format!("{b:02x}")).collect();
                    *p == format!("enc:{hex}") || *p == password
                }
                _ => false,
            };
        if !authed {
            return subsonic_err(40, "Wrong username or password", &api);
        }
        let folder_filter = |s: &&FakeSong| q.get("musicFolderId").is_none_or(|f| *f == s.folder);
        let page = |key: &str, size: &str| {
            let off: usize = q.get(key).and_then(|v| v.parse().ok()).unwrap_or(0);
            let n: usize = q.get(size).and_then(|v| v.parse().ok()).unwrap_or(20);
            (off, n)
        };
        match ep {
            "ping" => subsonic_ok(json!({}), &api),
            "getMusicFolders" => {
                let mut folders: Vec<&str> = songs.iter().map(|s| s.folder.as_str()).collect();
                folders.sort();
                folders.dedup();
                let list: Vec<Value> = folders
                    .iter()
                    .map(|f| json!({"id": f, "name": format!("Folder {f}")}))
                    .collect();
                subsonic_ok(json!({"musicFolders": {"musicFolder": list}}), &api)
            }
            "search3" => {
                if opts.strict_search && q.get("query").is_none_or(|v| v.is_empty()) {
                    return subsonic_ok(json!({"searchResult3": {}}), &api);
                }
                let (off, n) = page("songOffset", "songCount");
                let list: Vec<Value> = songs
                    .iter()
                    .filter(folder_filter)
                    .skip(off)
                    .take(n)
                    .map(song_json)
                    .collect();
                subsonic_ok(json!({"searchResult3": {"song": list}}), &api)
            }
            "getAlbumList2" => {
                let (off, n) = page("offset", "size");
                let mut albums: Vec<&FakeSong> = songs.iter().filter(folder_filter).collect();
                albums.sort_by(|a, b| a.album.cmp(&b.album));
                albums.dedup_by(|a, b| a.album_id == b.album_id);
                let list: Vec<Value> = albums
                    .iter()
                    .skip(off)
                    .take(n)
                    .map(|s| json!({"id": s.album_id, "name": s.album, "artist": s.artist}))
                    .collect();
                subsonic_ok(json!({"albumList2": {"album": list}}), &api)
            }
            "getAlbum" => {
                let id = q.get("id").cloned().unwrap_or_default();
                let list: Vec<Value> = songs
                    .iter()
                    .filter(|s| s.album_id == id)
                    .map(song_json)
                    .collect();
                if list.is_empty() {
                    return subsonic_err(70, "Album not found", &api);
                }
                subsonic_ok(json!({"album": {"id": id, "song": list}}), &api)
            }
            "getCoverArt" => match q.get("id").and_then(|id| id.strip_prefix("al-")) {
                Some(a) if songs.iter().any(|s| s.album_id == a) => {
                    Reply::Bytes(crate::png_image(64, 48), "image/png")
                }
                _ => subsonic_err(70, "Artwork not found", &api),
            },
            "download" | "stream" => match songs.iter().find(|s| Some(&s.id) == q.get("id")) {
                Some(s) => Reply::File(s.file.clone()),
                None => subsonic_err(70, "Song not found", &api),
            },
            other => subsonic_err(0, &format!("unknown endpoint {other}"), &api),
        }
    })
}

// ---- Jellyfin / Emby -------------------------------------------------------

/// Behaviour switches for the fake Jellyfin/Emby server.
#[derive(Debug, Clone, Default)]
pub struct JellyfinFakeOptions {
    /// Speak Emby: `X-Emby-Authorization` and `/Users/{id}/Items`.
    pub emby: bool,
    pub quick_connect: bool,
}

const JF_TOKEN: &str = "tok-123";
const JF_USER: &str = "user-1";

fn jf_item(s: &FakeSong) -> Value {
    json!({
        "Id": s.id, "Name": s.title, "Type": "Audio", "Album": s.album, "AlbumId": s.album_id,
        "AlbumArtist": s.artist, "AlbumArtists": [{"Name": s.artist, "Id": "aa"}],
        "Artists": [s.artist], "ArtistItems": [{"Name": s.artist, "Id": "a1"}],
        "IndexNumber": s.track, "ParentIndexNumber": 1, "ProductionYear": 2021,
        "RunTimeTicks": u64::from(s.duration_s) * 10_000_000, "Genres": ["Test"], "Container": "flac",
        "DateCreated": "2024-01-01T00:00:00.0000000Z", "Path": format!("/music/{}/{}.flac", s.album, s.title),
        "MediaSources": [{"Size": 1000, "Bitrate": 900_000, "Container": "flac"}],
        "ProviderIds": {"MusicBrainzTrack": format!("mb-{}", s.id)},
        "AlbumPrimaryImageTag": "tag1"
    })
}

/// A Jellyfin (or Emby) server over `songs`; views are the songs' folders.
pub fn jellyfin(
    songs: Vec<FakeSong>,
    user: &str,
    password: &str,
    opts: JellyfinFakeOptions,
) -> HttpFake {
    let (user, password) = (user.to_owned(), password.to_owned());
    let approved = Arc::new(Mutex::new(false));
    HttpFake::start(move |method, path, q, h, body| {
        let auth_header = if opts.emby {
            "x-emby-authorization"
        } else {
            "authorization"
        };
        let authed = h
            .get(auth_header)
            .is_some_and(|v| v.contains(&format!("Token=\"{JF_TOKEN}\"")))
            || q.get("api_key").is_some_and(|k| k == JF_TOKEN);
        let login = json!({"AccessToken": JF_TOKEN, "User": {"Id": JF_USER, "Name": user}, "ServerId": "srv"});
        match (method, path) {
            ("GET", "/System/Info/Public") => Reply::Json(
                200,
                json!({"ServerName": "Fake", "Version": "10.10.0", "Id": "srv",
                       "ProductName": if opts.emby { "Emby Server" } else { "Jellyfin Server" }}),
            ),
            ("POST", "/Users/AuthenticateByName") => {
                if h.get(auth_header)
                    .is_none_or(|v| !v.starts_with("MediaBrowser"))
                {
                    return Reply::Json(400, json!({}));
                }
                let b: Value = serde_json::from_str(body).unwrap_or_default();
                if b["Username"] == json!(user) && b["Pw"] == json!(password) {
                    Reply::Json(200, login)
                } else {
                    Reply::Json(401, json!({}))
                }
            }
            ("GET", "/QuickConnect/Enabled") => Reply::Json(200, json!(opts.quick_connect)),
            ("POST", "/QuickConnect/Initiate") => {
                Reply::Json(200, json!({"Code": "123456", "Secret": "qc-secret"}))
            }
            ("GET", "/QuickConnect/Connect") => {
                // The user approves on the second poll.
                let mut a = approved.lock().unwrap();
                let was = *a;
                *a = true;
                Reply::Json(200, json!({"Authenticated": was, "Secret": "qc-secret"}))
            }
            ("POST", "/Users/AuthenticateWithQuickConnect") => Reply::Json(200, login),
            _ if !authed => Reply::Json(401, json!({})),
            ("GET", p) if p == format!("/Users/{JF_USER}/Views") => {
                let mut folders: Vec<&str> = songs.iter().map(|s| s.folder.as_str()).collect();
                folders.sort();
                folders.dedup();
                let mut items: Vec<Value> = folders
                    .iter()
                    .map(|f| json!({"Id": format!("view-{f}"), "Name": format!("Music {f}"), "CollectionType": "music"}))
                    .collect();
                items.push(json!({"Id": "movies", "Name": "Movies", "CollectionType": "movies"}));
                Reply::Json(
                    200,
                    json!({"Items": items, "TotalRecordCount": items.len()}),
                )
            }
            ("GET", p)
                if p == if opts.emby {
                    format!("/Users/{JF_USER}/Items")
                } else {
                    "/Items".to_owned()
                } =>
            {
                if !opts.emby && q.get("userId").map(String::as_str) != Some(JF_USER) {
                    return Reply::Json(400, json!({}));
                }
                let view = q.get("ParentId").cloned().unwrap_or_default();
                let start: usize = q
                    .get("StartIndex")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let limit: usize = q.get("Limit").and_then(|v| v.parse().ok()).unwrap_or(100);
                let all: Vec<&FakeSong> = songs
                    .iter()
                    .filter(|s| format!("view-{}", s.folder) == view)
                    .collect();
                let items: Vec<Value> = all
                    .iter()
                    .skip(start)
                    .take(limit)
                    .map(|s| jf_item(s))
                    .collect();
                Reply::Json(200, json!({"Items": items, "TotalRecordCount": all.len()}))
            }
            ("GET", p) if p.starts_with("/Items/") && p.ends_with("/Images/Primary") => {
                let id = &p["/Items/".len()..p.len() - "/Images/Primary".len()];
                if songs.iter().any(|s| s.album_id == id) {
                    Reply::Bytes(crate::png_image(80, 80), "image/png")
                } else {
                    Reply::Json(404, json!({}))
                }
            }
            ("GET", p) if p.starts_with("/Audio/") && p.ends_with("/stream") => {
                let id = &p["/Audio/".len()..p.len() - "/stream".len()];
                match songs.iter().find(|s| s.id == id) {
                    Some(s) => Reply::File(s.file.clone()),
                    None => Reply::Json(404, json!({})),
                }
            }
            _ => Reply::Json(404, json!({})),
        }
    })
}

// ---- Plex (server and plex.tv on one fake) ---------------------------------

pub const PLEX_TOKEN: &str = "plex-tok";

/// A Plex server (sections = song folders) that also answers plex.tv's PIN
/// and resources endpoints, so the sign-in flow can be tested.
pub fn plex(songs: Vec<FakeSong>) -> HttpFake {
    let polls = Arc::new(Mutex::new(0u32));
    let self_url: Arc<Mutex<String>> = Arc::default();
    let fake_url = self_url.clone();
    let fake = HttpFake::start(move |method, path, q, h, _b| {
        let authed = h.get("x-plex-token").map(String::as_str) == Some(PLEX_TOKEN)
            || q.get("X-Plex-Token").map(String::as_str) == Some(PLEX_TOKEN);
        let has_client = h.contains_key("x-plex-client-identifier");
        match (method, path) {
            ("POST", "/api/v2/pins") if has_client => {
                Reply::Json(201, json!({"id": 4242, "code": "ABCD"}))
            }
            ("GET", "/api/v2/pins/4242") => {
                let mut p = polls.lock().unwrap();
                *p += 1;
                let token = if *p >= 2 {
                    json!(PLEX_TOKEN)
                } else {
                    Value::Null
                };
                Reply::Json(200, json!({"id": 4242, "code": "ABCD", "authToken": token}))
            }
            ("GET", "/api/v2/resources") if authed => Reply::Json(
                200,
                json!([
                    {"name": "Phone", "provides": "client,player", "connections": []},
                    {"name": "Fake PMS", "clientIdentifier": "pms-1", "provides": "server",
                     "accessToken": PLEX_TOKEN,
                     "connections": [{"uri": "https://remote.example:32400", "local": false},
                                     {"uri": *self_url.lock().unwrap(), "local": true}]}
                ]),
            ),
            ("GET", "/identity") => Reply::Json(
                200,
                json!({"MediaContainer": {"machineIdentifier": "pms-1", "version": "1.40.0"}}),
            ),
            _ if !authed => Reply::Json(401, json!({})),
            ("GET", "/library/sections") => {
                let mut folders: Vec<&str> = songs.iter().map(|s| s.folder.as_str()).collect();
                folders.sort();
                folders.dedup();
                let mut dirs: Vec<Value> = folders
                    .iter()
                    .map(|f| json!({"key": f, "title": format!("Music {f}"), "type": "artist"}))
                    .collect();
                dirs.push(json!({"key": "99", "title": "Movies", "type": "movie"}));
                Reply::Json(
                    200,
                    json!({"MediaContainer": {"size": dirs.len(), "Directory": dirs}}),
                )
            }
            ("GET", p) if p.starts_with("/library/sections/") && p.ends_with("/all") => {
                let key = &p["/library/sections/".len()..p.len() - "/all".len()];
                let start: usize = q
                    .get("X-Plex-Container-Start")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let size: usize = q
                    .get("X-Plex-Container-Size")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(50);
                let all: Vec<&FakeSong> = songs.iter().filter(|s| s.folder == key).collect();
                let md: Vec<Value> = all
                    .iter()
                    .skip(start)
                    .take(size)
                    .map(|s| {
                        json!({"ratingKey": s.id, "type": "track", "title": s.title, "parentTitle": s.album,
                               "parentRatingKey": s.album_id, "grandparentTitle": s.artist, "index": s.track,
                               "parentIndex": 1, "parentYear": 2019, "duration": s.duration_s * 1000,
                               "addedAt": 1_700_000_000, "Genre": [{"tag": "Test"}],
                               "Media": [{"container": "flac", "audioCodec": "flac", "bitrate": 900,
                                          "Part": [{"key": format!("/library/parts/{}/file.flac", s.id), "size": 1000}]}]})
                    })
                    .collect();
                Reply::Json(
                    200,
                    json!({"MediaContainer": {"size": md.len(), "totalSize": all.len(), "Metadata": md}}),
                )
            }
            ("GET", p) if p.starts_with("/library/parts/") => {
                let id = p["/library/parts/".len()..].split('/').next().unwrap_or("");
                match songs.iter().find(|s| s.id == id) {
                    Some(s) => Reply::File(s.file.clone()),
                    None => Reply::Json(404, json!({})),
                }
            }
            _ => Reply::Json(404, json!({})),
        }
    });
    *fake_url.lock().unwrap() = fake.base_url.clone();
    fake
}

// ---- Audiobookshelf ----------------------------------------------------------

/// An Audiobookshelf server: each song folder is one book, its songs the audio files.
pub fn audiobookshelf(songs: Vec<FakeSong>, user: &str, password: &str) -> HttpFake {
    let (user, password) = (user.to_owned(), password.to_owned());
    HttpFake::start(move |method, path, q, h, body| {
        let authed = h.get("authorization").map(String::as_str) == Some("Bearer abs-tok")
            || q.get("token").map(String::as_str) == Some("abs-tok");
        match (method, path) {
            ("GET", "/status") => {
                Reply::Json(200, json!({"isInit": true, "serverVersion": "2.17.0"}))
            }
            ("POST", "/login") => {
                let b: Value = serde_json::from_str(body).unwrap_or_default();
                if b["username"] == json!(user) && b["password"] == json!(password) {
                    Reply::Json(
                        200,
                        json!({"user": {"id": "u1", "username": user, "token": "abs-tok"}}),
                    )
                } else {
                    Reply::Text(401, "Unauthorized".into(), "text/plain")
                }
            }
            _ if !authed => Reply::Text(401, "Unauthorized".into(), "text/plain"),
            ("GET", "/api/libraries") => Reply::Json(
                200,
                json!({"libraries": [{"id": "lib-books", "name": "Books", "mediaType": "book"},
                                     {"id": "lib-pods", "name": "Podcasts", "mediaType": "podcast"}]}),
            ),
            ("GET", "/api/libraries/lib-books/items") => {
                let mut books: Vec<&str> = songs.iter().map(|s| s.folder.as_str()).collect();
                books.sort();
                books.dedup();
                let results: Vec<Value> = books
                    .iter()
                    .map(|b| {
                        let files: Vec<Value> = songs
                            .iter()
                            .filter(|s| s.folder == *b)
                            .map(|s| json!({"ino": s.id, "index": s.track, "duration": s.duration_s,
                                            "metadata": {"filename": format!("{}.flac", s.title), "ext": ".flac", "size": 1000}}))
                            .collect();
                        let first = songs.iter().find(|s| s.folder == *b).expect("book has files");
                        json!({"id": format!("book-{b}"), "addedAt": 1_700_000_000_000i64, "mediaType": "book",
                               "media": {"metadata": {"title": first.album, "authors": [{"id": "au", "name": first.artist}],
                                                      "narrators": ["Reader"], "genres": ["Fiction"], "publishedYear": "2001"},
                                         "audioFiles": files}})
                    })
                    .collect();
                Reply::Json(
                    200,
                    json!({"results": results, "total": results.len(), "limit": 100, "page": 0}),
                )
            }
            ("GET", p) if p.starts_with("/api/items/") && p.contains("/file/") => {
                let ino = p.rsplit('/').next().unwrap_or("");
                match songs.iter().find(|s| s.id == ino) {
                    Some(s) => Reply::File(s.file.clone()),
                    None => Reply::Json(404, json!({})),
                }
            }
            ("PATCH", p) if p.starts_with("/api/me/progress/") => Reply::Json(200, json!({})),
            _ => Reply::Json(404, json!({})),
        }
    })
}

// ---- Kodi ------------------------------------------------------------------------

/// Kodi's JSON-RPC and `/vfs/` with HTTP Basic `user:password`.
pub fn kodi(songs: Vec<FakeSong>, user: &str, password: &str, api_major: u64) -> HttpFake {
    let expected = format!(
        "Basic {}",
        data_encoding::BASE64.encode(format!("{user}:{password}").as_bytes())
    );
    HttpFake::start(move |method, path, _q, h, body| {
        if h.get("authorization") != Some(&expected) {
            return Reply::Text(401, "Unauthorized".into(), "text/plain");
        }
        match (method, path) {
            ("POST", "/jsonrpc") => {
                let req: Value = serde_json::from_str(body).unwrap_or_default();
                let result = match req["method"].as_str() {
                    Some("JSONRPC.Version") => {
                        json!({"version": {"major": api_major, "minor": 0, "patch": 0}})
                    }
                    Some("AudioLibrary.GetSongs") => {
                        let start = req
                            .pointer("/params/limits/start")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as usize;
                        let end = req
                            .pointer("/params/limits/end")
                            .and_then(Value::as_u64)
                            .unwrap_or(50) as usize;
                        let list: Vec<Value> = songs
                            .iter()
                            .enumerate()
                            .skip(start)
                            .take(end.saturating_sub(start))
                            .map(|(i, s)| json!({"songid": i + 1, "label": s.title, "title": s.title,
                                                  "artist": [s.artist], "albumartist": [s.artist], "album": s.album,
                                                  "albumid": 7, "track": s.track, "disc": 1, "duration": s.duration_s,
                                                  "year": 2018, "genre": ["Test"], "file": s.file.to_string_lossy(),
                                                  "dateadded": "2024-01-01 10:00:00"}))
                            .collect();
                        json!({"songs": list, "limits": {"start": start, "end": start + list.len(), "total": songs.len()}})
                    }
                    _ => {
                        return Reply::Json(
                            200,
                            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601, "message": "Method not found."}}),
                        );
                    }
                };
                Reply::Json(200, json!({"jsonrpc": "2.0", "id": 1, "result": result}))
            }
            ("GET", p) if p.starts_with("/vfs/") => {
                let file: String = url::form_urlencoded::parse(format!("f={}", &p[5..]).as_bytes())
                    .next()
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                match songs.iter().find(|s| s.file.to_string_lossy() == file) {
                    Some(s) => Reply::File(s.file.clone()),
                    None => Reply::Text(404, "not found".into(), "text/plain"),
                }
            }
            _ => Reply::Json(404, json!({})),
        }
    })
}

// ---- WebDAV ------------------------------------------------------------------

fn http_date(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mn = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m - 1) as usize];
    format!(
        "{wd}, {d:02} {mn} {y} {:02}:{:02}:{:02} GMT",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn href(p: &str) -> String {
    p.split('/')
        .map(|seg| {
            url::form_urlencoded::byte_serialize(seg.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A WebDAV server exposing `root` under the URL path `/dav/`, with Basic auth.
pub fn webdav(root: PathBuf, user: &str, password: &str) -> HttpFake {
    let expected = format!(
        "Basic {}",
        data_encoding::BASE64.encode(format!("{user}:{password}").as_bytes())
    );
    HttpFake::start(move |method, path, _q, h, _b| {
        if h.get("authorization") != Some(&expected) {
            return Reply::Text(401, "Unauthorized".into(), "text/plain");
        }
        let decoded: String =
            url::form_urlencoded::parse(format!("p={}", path.replace('+', "%2B")).as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
        let Some(rel) = decoded.strip_prefix("/dav") else {
            return Reply::Text(404, "no".into(), "text/plain");
        };
        let fs = root.join(rel.trim_start_matches('/'));
        match method {
            "PROPFIND" => {
                if h.get("depth").map(String::as_str) != Some("1") {
                    return Reply::Text(403, "Depth infinity refused".into(), "text/plain");
                }
                let Ok(meta) = std::fs::metadata(&fs) else {
                    return Reply::Text(404, "missing".into(), "text/plain");
                };
                let mut entries = vec![(decoded.clone(), meta.clone())];
                if meta.is_dir() {
                    let mut kids: Vec<_> = std::fs::read_dir(&fs)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .collect();
                    kids.sort_by_key(|e| e.file_name());
                    for k in kids {
                        let name = k.file_name().to_string_lossy().into_owned();
                        let m = k.metadata().expect("metadata");
                        let base = decoded.trim_end_matches('/');
                        entries.push((
                            format!("{base}/{name}{}", if m.is_dir() { "/" } else { "" }),
                            m,
                        ));
                    }
                }
                let mut xml = String::from(
                    r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">"#,
                );
                for (p, m) in entries {
                    let mtime = http_date(m.modified().expect("mtime"));
                    let props = if m.is_dir() {
                        format!(
                            "<d:resourcetype><d:collection/></d:resourcetype><d:getlastmodified>{mtime}</d:getlastmodified>"
                        )
                    } else {
                        format!(
                            "<d:resourcetype/><d:getcontentlength>{}</d:getcontentlength><d:getlastmodified>{mtime}</d:getlastmodified>",
                            m.len()
                        )
                    };
                    xml.push_str(&format!(
                        "<d:response><d:href>{}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                        href(&p)
                    ));
                }
                xml.push_str("</d:multistatus>");
                Reply::Text(207, xml, "application/xml; charset=utf-8")
            }
            "GET" if fs.is_file() => Reply::File(fs),
            _ => Reply::Text(404, "missing".into(), "text/plain"),
        }
    })
}
