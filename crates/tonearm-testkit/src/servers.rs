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
pub struct HttpFake {
    pub base_url: String,
    server: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
    /// Request paths (with query) in arrival order.
    pub requests: Arc<Mutex<Vec<String>>>,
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
    File(PathBuf),
}

impl HttpFake {
    /// Serves `handler` on 127.0.0.1 (random port).
    pub fn start<F>(handler: F) -> HttpFake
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
        let (srv, log) = (server.clone(), requests.clone());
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
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let reply = handler(req.method().as_str(), path, &q, &headers, &body);
                let _ = respond(req, reply, headers.get("range").map(String::as_str));
            }
        });
        HttpFake {
            base_url,
            server,
            thread: Some(thread),
            requests,
        }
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

fn respond(req: tiny_http::Request, reply: Reply, range: Option<&str>) -> std::io::Result<()> {
    match reply {
        Reply::Json(code, v) => req.respond(
            tiny_http::Response::from_string(v.to_string())
                .with_status_code(code)
                .with_header(header("Content-Type", "application/json")),
        ),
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
                        tiny_http::Response::from_data(buf)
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
                        tiny_http::Response::from_data(buf)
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
            "download" | "stream" => match songs.iter().find(|s| Some(&s.id) == q.get("id")) {
                Some(s) => Reply::File(s.file.clone()),
                None => subsonic_err(70, "Song not found", &api),
            },
            other => subsonic_err(0, &format!("unknown endpoint {other}"), &api),
        }
    })
}
