//! Blocking HTTP for providers: JSON requests with timeouts, and a seekable
//! range reader used both to stream audio and to read tags of remote files.
//!
//! Credentials in a URL's userinfo (`https://user:pass@host/…`) are sent as
//! HTTP Basic auth and stripped from the request line, so a single URL string
//! can describe an authenticated stream.

use data_encoding::BASE64;
use serde::de::DeserializeOwned;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

// ---- playback priority ------------------------------------------------------
//
// Audio streams and background downloads (covers, metadata) often share one
// slow link to a home server. Playback wins: while an audio chunk is being
// fetched, background requests wait (bounded), and at most
// `BACKGROUND_SLOTS` background downloads run at once. Without this, the
// first launch (no cover cache, full sync) starves the audio stream.

/// Audio chunk requests in flight.
static AUDIO_FETCHES: AtomicUsize = AtomicUsize::new(0);
/// Background downloads allowed at the same time.
pub const BACKGROUND_SLOTS: usize = 2;
static BACKGROUND: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

struct AudioFetch;

impl AudioFetch {
    fn begin() -> Self {
        AUDIO_FETCHES.fetch_add(1, Ordering::SeqCst);
        AudioFetch
    }
}

impl Drop for AudioFetch {
    fn drop(&mut self) {
        AUDIO_FETCHES.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether an audio chunk is being downloaded right now.
pub fn audio_fetching() -> bool {
    AUDIO_FETCHES.load(Ordering::SeqCst) > 0
}

/// A background download slot; released on drop.
#[derive(Debug)]
pub struct BackgroundSlot(());

impl Drop for BackgroundSlot {
    fn drop(&mut self) {
        let (lock, cv) = &BACKGROUND;
        if let Ok(mut n) = lock.lock() {
            *n = n.saturating_sub(1);
        }
        cv.notify_one();
    }
}

/// Waits for a background download slot, then while audio is being fetched
/// (each wait bounded by `max_wait`, so background work is delayed, never
/// stopped).
pub fn background_slot(max_wait: Duration) -> BackgroundSlot {
    let (lock, cv) = &BACKGROUND;
    let mut n = lock.lock().unwrap_or_else(|e| e.into_inner());
    let deadline = Instant::now() + max_wait;
    while *n >= BACKGROUND_SLOTS && Instant::now() < deadline {
        n = cv
            .wait_timeout(n, deadline.saturating_duration_since(Instant::now()))
            .map(|(g, _)| g)
            .unwrap_or_else(|e| e.into_inner().0);
    }
    *n += 1;
    drop(n);
    let deadline = Instant::now() + max_wait;
    while audio_fetching() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    BackgroundSlot(())
}

/// Identifies us to servers (some log it, Jellyfin shows it).
pub const USER_AGENT: &str = concat!("Tonearm/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("HTTP {0}")]
    Status(u16),
    #[error("cannot reach the server: {0}")]
    Transport(String),
    #[error("unexpected response: {0}")]
    Body(String),
    #[error("invalid URL: {0}")]
    Url(String),
}

impl HttpError {
    pub fn status(&self) -> Option<u16> {
        match self {
            HttpError::Status(s) => Some(*s),
            _ => None,
        }
    }
}

impl From<ureq::Error> for HttpError {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::StatusCode(s) => HttpError::Status(s),
            ureq::Error::Json(j) => HttpError::Body(j.to_string()),
            other => HttpError::Transport(other.to_string()),
        }
    }
}

/// A shared, pooled client.
#[derive(Debug, Clone)]
pub struct Client {
    agent: ureq::Agent,
}

impl Default for Client {
    fn default() -> Self {
        Client::new(Duration::from_secs(30))
    }
}

/// Splits `user:pass@` out of a URL: returns the clean URL and a Basic header value.
pub fn split_userinfo(url: &str) -> Result<(String, Option<String>), HttpError> {
    let mut u = url::Url::parse(url).map_err(|e| HttpError::Url(format!("{url}: {e}")))?;
    if u.username().is_empty() && u.password().is_none() {
        return Ok((url.to_owned(), None));
    }
    let decode = |s: &str| {
        url::form_urlencoded::parse(format!("x={s}").as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    };
    let user = decode(u.username());
    let pass = decode(u.password().unwrap_or(""));
    let _ = u.set_username("");
    let _ = u.set_password(None);
    let basic = format!(
        "Basic {}",
        BASE64.encode(format!("{user}:{pass}").as_bytes())
    );
    Ok((u.to_string(), Some(basic)))
}

/// Puts credentials into a URL's userinfo (for [`split_userinfo`] at the other end).
pub fn with_userinfo(url: &str, user: &str, pass: &str) -> Result<String, HttpError> {
    let mut u = url::Url::parse(url).map_err(|e| HttpError::Url(format!("{url}: {e}")))?;
    u.set_username(user)
        .map_err(|_| HttpError::Url(url.into()))?;
    u.set_password(Some(pass))
        .map_err(|_| HttpError::Url(url.into()))?;
    Ok(u.to_string())
}

impl Client {
    pub fn new(timeout: Duration) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(timeout))
            .user_agent(USER_AGENT)
            // WebDAV needs PROPFIND.
            .allow_non_standard_methods(true)
            .build()
            .into();
        Client { agent }
    }

    /// GET returning parsed JSON.
    pub fn get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<T, HttpError> {
        let (url, basic) = split_userinfo(url)?;
        let mut req = self.agent.get(&url).header("Accept", "application/json");
        if let Some(b) = &basic {
            req = req.header("Authorization", b);
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        Ok(req.call()?.body_mut().read_json()?)
    }

    /// POST a JSON body, returning parsed JSON.
    pub fn post_json<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &serde_json::Value,
    ) -> Result<T, HttpError> {
        let (url, basic) = split_userinfo(url)?;
        let mut req = self.agent.post(&url).header("Accept", "application/json");
        if let Some(b) = &basic {
            req = req.header("Authorization", b);
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        Ok(req.send_json(body)?.body_mut().read_json()?)
    }

    /// Any method with a raw body; returns status and body text (no error on 4xx/5xx).
    pub fn request_text(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Result<(u16, String), HttpError> {
        let (url, basic) = split_userinfo(url)?;
        let mut builder = ureq::http::Request::builder().method(method).uri(&url);
        if let Some(b) = &basic {
            builder = builder.header("Authorization", b.as_str());
        }
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req = builder
            .body(body.unwrap_or("").to_owned())
            .map_err(|e| HttpError::Url(e.to_string()))?;
        let agent = self
            .agent
            .configure_request(req)
            .http_status_as_error(false)
            .build();
        let mut resp = self.agent.run(agent)?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().map_err(HttpError::from)?;
        Ok((status, text))
    }

    /// Opens a seekable reader over `url` (range requests).
    /// A seekable reader for background work (tags, covers): no read-ahead,
    /// no priority.
    pub fn reader(&self, url: &str) -> Result<RangeReader, HttpError> {
        RangeReader::open(self.agent.clone(), url, false)
    }

    /// A reader for playback: fetches the next chunk while the current one is
    /// decoded, and has priority over background downloads.
    pub fn stream(&self, url: &str) -> Result<RangeReader, HttpError> {
        RangeReader::open(self.agent.clone(), url, true)
    }
}

/// A chunk being fetched on a background thread.
type Prefetch = std::thread::JoinHandle<Result<Vec<u8>, String>>;

/// Bytes fetched per range request.
const CHUNK: u64 = 256 * 1024;

/// `Read + Seek` over an HTTP resource. Uses range requests when the server
/// supports them; otherwise reads the body as a stream (not seekable).
pub struct RangeReader {
    agent: ureq::Agent,
    url: String,
    auth: Option<String>,
    len: Option<u64>,
    pos: u64,
    buf: Vec<u8>,
    buf_start: u64,
    /// Sequential fallback for servers without range support (transcoded streams).
    stream: Option<ureq::BodyReader<'static>>,
    content_type: Option<String>,
    /// Playback reader: read-ahead and priority (see `Client::stream`).
    playback: bool,
    /// The next chunk being fetched in the background: (start, result).
    ahead: Option<(u64, Prefetch)>,
}

impl std::fmt::Debug for RangeReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RangeReader")
            .field("len", &self.len)
            .field("pos", &self.pos)
            .field("seekable", &self.is_seekable())
            .finish_non_exhaustive()
    }
}

fn io_err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl RangeReader {
    fn open(agent: ureq::Agent, url: &str, playback: bool) -> Result<Self, HttpError> {
        let (url, auth) = split_userinfo(url)?;
        let mut r = RangeReader {
            agent,
            url,
            auth,
            len: None,
            pos: 0,
            buf: Vec::new(),
            buf_start: 0,
            stream: None,
            content_type: None,
            playback,
            ahead: None,
        };
        {
            let _f = playback.then(AudioFetch::begin);
            r.fetch_first()?;
        }
        r.read_ahead();
        Ok(r)
    }

    /// End (inclusive) of the chunk starting at `start`, or `None` past the end.
    fn chunk_end(&self, start: u64) -> Option<u64> {
        match self.len {
            Some(l) if start >= l => None,
            Some(l) => Some((start + CHUNK).min(l) - 1),
            None => Some(start + CHUNK - 1),
        }
    }

    /// Starts fetching the chunk after the buffer (playback readers only).
    fn read_ahead(&mut self) {
        if !self.playback || self.stream.is_some() || self.ahead.is_some() {
            return;
        }
        let start = self.buf_start + self.buf.len() as u64;
        let Some(end) = self.chunk_end(start) else {
            return;
        };
        let (agent, url, auth) = (self.agent.clone(), self.url.clone(), self.auth.clone());
        let handle = std::thread::Builder::new()
            .name("tonearm-readahead".into())
            .spawn(move || {
                let _f = AudioFetch::begin();
                let mut req = agent
                    .get(&url)
                    .header("Range", format!("bytes={start}-{end}"));
                if let Some(a) = &auth {
                    req = req.header("Authorization", a);
                }
                let mut resp = req.call().map_err(|e| e.to_string())?;
                if resp.status().as_u16() != 206 {
                    return Err("server stopped honouring range requests".into());
                }
                resp.body_mut().read_to_vec().map_err(|e| e.to_string())
            });
        if let Ok(h) = handle {
            self.ahead = Some((start, h));
        }
    }

    fn get(
        &self,
        range: Option<(u64, u64)>,
    ) -> Result<ureq::http::Response<ureq::Body>, HttpError> {
        let mut req = self.agent.get(&self.url);
        if let Some(a) = &self.auth {
            req = req.header("Authorization", a);
        }
        if let Some((a, b)) = range {
            req = req.header("Range", format!("bytes={a}-{b}"));
        }
        Ok(req.call()?)
    }

    fn fetch_first(&mut self) -> Result<(), HttpError> {
        let mut resp = self.get(Some((0, CHUNK - 1)))?;
        self.content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if resp.status().as_u16() == 206 {
            self.len = resp
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit('/').next())
                .and_then(|t| t.parse().ok());
            self.buf = resp.body_mut().read_to_vec().map_err(HttpError::from)?;
            self.buf_start = 0;
        } else {
            // No range support: stream sequentially.
            self.len = resp.body().content_length();
            let (_, body) = resp.into_parts();
            self.stream = Some(body.into_reader());
        }
        Ok(())
    }

    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    pub fn len(&self) -> Option<u64> {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == Some(0)
    }

    pub fn is_seekable(&self) -> bool {
        self.stream.is_none() && self.len.is_some()
    }

    fn fill(&mut self) -> io::Result<()> {
        // The chunk fetched ahead, if the read continues where it starts (a
        // seek elsewhere drops it: the thread finishes and is discarded).
        if let Some((start, h)) = self.ahead.take()
            && start == self.pos
        {
            let _f = AudioFetch::begin();
            if let Ok(Ok(buf)) = h.join()
                && !buf.is_empty()
            {
                self.buf = buf;
                self.buf_start = start;
                self.read_ahead();
                return Ok(());
            }
            // Failed: fetch it again in the foreground below.
        }
        let Some(end) = self.chunk_end(self.pos) else {
            return Ok(());
        };
        {
            let _f = self.playback.then(AudioFetch::begin);
            let mut resp = self.get(Some((self.pos, end))).map_err(io_err)?;
            if resp.status().as_u16() != 206 {
                return Err(io_err("server stopped honouring range requests"));
            }
            self.buf = resp.body_mut().read_to_vec().map_err(io_err)?;
            self.buf_start = self.pos;
        }
        self.read_ahead();
        Ok(())
    }
}

impl Read for RangeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if let Some(s) = &mut self.stream {
            let n = s.read(out)?;
            self.pos += n as u64;
            return Ok(n);
        }
        let in_buf = |r: &Self| r.pos >= r.buf_start && r.pos < r.buf_start + r.buf.len() as u64;
        if !in_buf(self) {
            self.fill()?;
            if !in_buf(self) {
                return Ok(0);
            }
        }
        let off = (self.pos - self.buf_start) as usize;
        let n = out.len().min(self.buf.len() - off);
        out[..n].copy_from_slice(&self.buf[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => match self.len {
                Some(l) => l as i64 + d,
                None => return Err(io::Error::new(io::ErrorKind::Unsupported, "unknown length")),
            },
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        let target = target as u64;
        if self.stream.is_some() {
            if target == self.pos {
                return Ok(target);
            }
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "stream is not seekable",
            ));
        }
        self.pos = target;
        Ok(target)
    }
}
