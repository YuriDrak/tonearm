//! WebDAV (A01 §3.4): Nextcloud, ownCloud, Apache/nginx DAV, rclone serve…
//!
//! * Listing: `PROPFIND` with `Depth: 1`, walked folder by folder (some
//!   servers refuse `Depth: infinity`).
//! * Change detection: size and `getlastmodified`, like local folders.
//! * Tags are read through the range reader, so only the parts of a file the
//!   tag parser needs are downloaded.
//! * Auth: HTTP Basic (credentials travel as URL userinfo to the reader).

use crate::CancelFlag;
use crate::http::{Client, HttpError, with_userinfo};
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport};
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::Ordering;
use tonearm_core::model::{MediaKind, Provider, TagOptions};
use tonearm_library::Database;
use tonearm_library::tags::{FileFacts, is_audio_path, read_track};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WebDavConfig {
    /// Folder URL, e.g. `https://cloud.example/remote.php/dav/files/ann/Music/`.
    pub base_url: String,
    pub username: String,
    /// Extra folders as absolute WebDAV paths on the same server.
    pub folders: Vec<String>,
    /// Folders (absolute paths) excluded from the library.
    pub exclude: Vec<String>,
    pub min_duration_ms: Option<u64>,
    pub tags: TagOptions,
}

#[derive(Debug, thiserror::Error)]
pub enum WebDavError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("wrong username or password")]
    Auth,
    #[error("not a WebDAV folder ({0})")]
    NotDav(String),
    #[error("cannot parse the folder listing: {0}")]
    Xml(String),
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

/// One `<response>` of a multistatus listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// Decoded absolute path.
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_ms: Option<i64>,
}

impl WebDavConfig {
    pub fn from_json(v: &Value) -> Result<Self, WebDavError> {
        let c: WebDavConfig =
            serde_json::from_value(v.clone()).map_err(|e| WebDavError::Config(e.to_string()))?;
        url::Url::parse(c.base_url.trim())
            .map_err(|e| WebDavError::Config(format!("server URL: {e}")))?;
        Ok(c)
    }

    fn url(&self) -> url::Url {
        url::Url::parse(self.base_url.trim()).expect("validated")
    }

    /// Scheme, host and port (`https://host:port`).
    pub fn origin(&self) -> String {
        self.url().origin().ascii_serialization()
    }

    /// Folders to scan, as decoded absolute paths ending with `/`.
    pub fn roots(&self) -> Vec<String> {
        let mut roots = vec![decode(self.url().path())];
        roots.extend(self.folders.iter().cloned());
        roots
            .into_iter()
            .map(|r| if r.ends_with('/') { r } else { format!("{r}/") })
            .collect()
    }

    /// Full URL of a decoded path, with credentials when a password is given.
    pub fn file_url(&self, path: &str, password: Option<&str>) -> Result<String, HttpError> {
        let mut u = self.url();
        u.set_path(path);
        u.set_query(None);
        match password {
            Some(p) if !self.username.is_empty() => with_userinfo(u.as_str(), &self.username, p),
            _ => Ok(u.to_string()),
        }
    }
}

fn decode(p: &str) -> String {
    percent_decode(p)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 3 <= b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// RFC 1123 (`Mon, 01 Jan 2024 10:00:00 GMT`) to ms since the epoch.
pub fn rfc1123_ms(s: &str) -> Option<i64> {
    let mut it = s.split_whitespace().skip(1);
    let day: u32 = it.next()?.parse().ok()?;
    let month = match it.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: u32 = it.next()?.parse().ok()?;
    let time = it.next()?;
    crate::sync::iso8601_ms(&format!("{year:04}-{month:02}-{day:02}T{time}Z"))
}

/// Parses a `207 Multi-Status` body (namespace prefixes vary between servers).
pub fn parse_multistatus(xml: &str) -> Result<Vec<Entry>, WebDavError> {
    let mut r = quick_xml::Reader::from_str(xml);
    r.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut cur: Option<Entry> = None;
    let mut ok_propstat = true;
    let mut in_propstat = false;
    let mut pending: Option<Entry> = None;
    let mut text_for: Option<&'static str> = None;
    loop {
        match r
            .read_event()
            .map_err(|e| WebDavError::Xml(e.to_string()))?
        {
            Event::Start(e) => {
                let name = e.local_name();
                match name.as_ref() {
                    b"response" => cur = Some(Entry::default()),
                    b"propstat" => {
                        in_propstat = true;
                        ok_propstat = true;
                        pending = cur.clone();
                    }
                    b"collection" => {
                        if let Some(p) = pending.as_mut() {
                            p.is_dir = true;
                        }
                    }
                    b"href" => text_for = Some("href"),
                    b"getcontentlength" => text_for = Some("len"),
                    b"getlastmodified" => text_for = Some("mod"),
                    b"status" => text_for = Some("status"),
                    _ => text_for = None,
                }
            }
            Event::Empty(e) => {
                if e.local_name().as_ref() == b"collection"
                    && let Some(p) = pending.as_mut()
                {
                    p.is_dir = true;
                }
            }
            Event::Text(t) => {
                let t = t
                    .unescape()
                    .map_err(|e| WebDavError::Xml(e.to_string()))?
                    .into_owned();
                match text_for {
                    Some("href") => {
                        if let Some(c) = cur.as_mut() {
                            let path = url::Url::parse(&t)
                                .map(|u| u.path().to_owned())
                                .unwrap_or(t);
                            c.path = decode(&path);
                        }
                    }
                    Some("len") => {
                        if let Some(p) = pending.as_mut() {
                            p.size = t.trim().parse().ok();
                        }
                    }
                    Some("mod") => {
                        if let Some(p) = pending.as_mut() {
                            p.mtime_ms = rfc1123_ms(t.trim());
                        }
                    }
                    Some("status") if in_propstat => ok_propstat = t.contains(" 200"),
                    _ => {}
                }
            }
            Event::End(e) => {
                text_for = None;
                match e.local_name().as_ref() {
                    b"propstat" => {
                        in_propstat = false;
                        if ok_propstat && let (Some(c), Some(p)) = (cur.as_mut(), pending.take()) {
                            let path = c.path.clone();
                            *c = Entry { path, ..p };
                        }
                    }
                    b"response" => {
                        if let Some(c) = cur.take() {
                            out.push(c);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>"#;

/// Lists one folder (its direct children; the folder itself is left out).
pub fn list(
    client: &Client,
    cfg: &WebDavConfig,
    password: Option<&str>,
    folder: &str,
) -> Result<Vec<Entry>, WebDavError> {
    let url = cfg.file_url(folder, password)?;
    let (status, body) = client.request_text(
        "PROPFIND",
        &url,
        &[
            ("Depth", "1"),
            ("Content-Type", "application/xml; charset=utf-8"),
        ],
        Some(PROPFIND_BODY),
    )?;
    match status {
        207 => {}
        401 | 403 => return Err(WebDavError::Auth),
        s => return Err(WebDavError::NotDav(format!("HTTP {s} for {folder}"))),
    }
    let me = folder.trim_end_matches('/');
    Ok(parse_multistatus(&body)?
        .into_iter()
        .filter(|e| e.path.trim_end_matches('/') != me)
        .collect())
}

pub fn sync(
    db: &Database,
    provider: &Provider,
    password: Option<&str>,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, WebDavError> {
    let cfg = WebDavConfig::from_json(&provider.config)?;
    let client = Client::default();
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let mut complete = true;
    let mut cancelled = false;
    let excluded = |p: &str| {
        cfg.exclude
            .iter()
            .any(|x| p.starts_with(x.trim_end_matches('/')))
    };
    'roots: for root in cfg.roots() {
        let name = root
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("/")
            .to_owned();
        let lib = db.upsert_library(provider.id, &root, &name, MediaKind::Music)?;
        let mut queue = VecDeque::from([root.clone()]);
        while let Some(folder) = queue.pop_front() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'roots;
            }
            let entries = match list(&client, &cfg, password, &folder) {
                Ok(e) => e,
                Err(e @ WebDavError::Auth) => return Err(e),
                Err(e) => {
                    // An unreadable folder keeps its tracks (no removals this time).
                    complete = false;
                    ingest.fail(&folder, e.to_string());
                    continue;
                }
            };
            for e in entries {
                if excluded(&e.path) {
                    continue;
                }
                if e.is_dir {
                    queue.push_back(if e.path.ends_with('/') {
                        e.path
                    } else {
                        format!("{}/", e.path)
                    });
                    continue;
                }
                if !is_audio_path(Path::new(&e.path))
                    || ingest.unchanged(&e.path, e.size, e.mtime_ms)
                {
                    continue;
                }
                let facts = FileFacts {
                    provider_id: provider.id,
                    library_id: Some(lib.id),
                    remote_id: &e.path,
                    path: Path::new(&e.path),
                    size: e.size.unwrap_or(0),
                    mtime_ms: e.mtime_ms.unwrap_or(0),
                };
                let parsed = cfg
                    .file_url(&e.path, password)
                    .map_err(|x| x.to_string())
                    .and_then(|u| client.reader(&u).map_err(|x| x.to_string()))
                    .and_then(|r| {
                        read_track(BufReader::with_capacity(64 * 1024, r), &facts, &cfg.tags)
                            .map_err(|x| x.to_string())
                    });
                match parsed {
                    Ok(t)
                        if cfg
                            .min_duration_ms
                            .is_some_and(|m| t.duration_ms.is_some_and(|d| d < m)) =>
                    {
                        ingest.report_mut().skipped_short += 1;
                    }
                    Ok(t) => ingest.push(t)?,
                    Err(err) => ingest.fail(&e.path, err),
                }
                let n = ingest.report().files_found;
                progress(Progress {
                    phase: Phase::Reading,
                    files_found: n,
                    files_processed: n,
                });
            }
        }
    }
    Ok(ingest.finish(complete, cancelled)?)
}

/// Stream URL of a synced file (its remote id is the decoded path).
pub fn stream_url(cfg: &WebDavConfig, password: Option<&str>, path: &str) -> Option<String> {
    cfg.file_url(path, password).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nextcloud_and_apache_listings() {
        let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns">
 <d:response><d:href>/remote.php/dav/files/ann/Music/</d:href>
  <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype><d:getlastmodified>Mon, 01 Jan 2024 10:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  <d:propstat><d:prop><d:getcontentlength/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
 <d:response><d:href>/remote.php/dav/files/ann/Music/Caf%C3%A9%20Album/</d:href>
  <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>/remote.php/dav/files/ann/Music/01%20Song.flac</d:href>
  <d:propstat><d:prop><d:resourcetype/><d:getcontentlength>12345</d:getcontentlength><d:getlastmodified>Tue, 02 Jan 2024 00:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;
        let e = parse_multistatus(xml).unwrap();
        assert_eq!(e.len(), 3);
        assert!(e[0].is_dir && e[1].is_dir && !e[2].is_dir);
        assert_eq!(e[1].path, "/remote.php/dav/files/ann/Music/Café Album/");
        assert_eq!(e[2].path, "/remote.php/dav/files/ann/Music/01 Song.flac");
        assert_eq!(e[2].size, Some(12_345));
        assert_eq!(e[2].mtime_ms, Some(1_704_153_600_000));

        let apache = r#"<D:multistatus xmlns:D="DAV:"><D:response xmlns:lp1="DAV:">
<D:href>http://h/dav/a%20b.mp3</D:href><D:propstat><D:prop><lp1:resourcetype/><lp1:getcontentlength>9</lp1:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"#;
        let e = parse_multistatus(apache).unwrap();
        assert_eq!(
            (e[0].path.as_str(), e[0].size, e[0].is_dir),
            ("/dav/a b.mp3", Some(9), false)
        );
    }

    #[test]
    fn urls_and_dates() {
        let cfg = WebDavConfig {
            base_url: "https://cloud.example/dav/Music".into(),
            username: "ann".into(),
            ..Default::default()
        };
        assert_eq!(cfg.roots(), ["/dav/Music/"]);
        let u = cfg
            .file_url("/dav/Music/Café/01 a.flac", Some("p@ss"))
            .unwrap();
        assert_eq!(
            u,
            "https://ann:p%40ss@cloud.example/dav/Music/Caf%C3%A9/01%20a.flac"
        );
        assert_eq!(rfc1123_ms("Thu, 01 Jan 1970 00:00:01 GMT"), Some(1000));
    }
}
