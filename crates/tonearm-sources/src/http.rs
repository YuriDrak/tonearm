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

    /// A reader for playback: progressive (bytes are readable as they
    /// arrive), with priority over background downloads. See [`StreamReader`].
    pub fn stream(&self, url: &str) -> Result<StreamReader, HttpError> {
        StreamReader::open(self.agent.clone(), url)
    }

    /// The pre-progressive playback reader (256 KB range chunks fetched one
    /// ahead). Kept for comparison measurements.
    pub fn chunked_stream(&self, url: &str) -> Result<RangeReader, HttpError> {
        RangeReader::open(self.agent.clone(), url, true)
    }
}

// ---- progressive playback reader --------------------------------------------

/// Bytes kept from the start of the resource whatever the window: probes
/// and container indexes read there, and a restart from 0 must not refetch.
const HEAD_BYTES: usize = 256 * 1024;
/// Bytes kept behind the read position (short seeks back are free).
const KEEP_BEHIND: usize = 8 * 1024 * 1024;
/// The download pauses this far ahead of the read position.
const AHEAD_CAP: usize = 48 * 1024 * 1024;
/// Below this much ahead of the reader the stream is urgent: it holds the
/// playback priority, and other streams (the next item) yield to it.
const URGENT_AHEAD: usize = 1024 * 1024;
/// A read this far beyond the downloaded end waits for the download rather
/// than starting a new request.
const WAIT_GAP: u64 = 512 * 1024;
/// A read waits this long for bytes before failing.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A read waits this long for the tail prefetch before moving the download.
const TAIL_WAIT: Duration = Duration::from_secs(1);
/// Size of one network read.
const PIECE: usize = 32 * 1024;
/// First request after a seek is bounded to this (see `download`).
const PROBE_WINDOW: u64 = 64 * 1024;
/// Reads this close to the end (tags, indexes) are served by a separate
/// bounded request and do not cancel the download. Fetched as soon as the
/// length is known: format probes read the ID3v1/APE footer before the
/// first packet, and on a tunnelled link that request cost ~1 s in series.
const TAIL_BYTES: u64 = 16 * 1024;

#[derive(Debug, Default)]
struct StreamState {
    /// Offset of `data[0]`.
    base: u64,
    data: Vec<u8>,
    head: Vec<u8>,
    /// The last bytes of the resource and their offset (see [`TAIL_BYTES`]).
    tail: Vec<u8>,
    tail_base: u64,
    /// The tail prefetch is in flight.
    tail_pending: bool,
    len: Option<u64>,
    /// The server answers range requests (206).
    ranges: bool,
    /// The first response arrived (`len`/`ranges` known) or failed.
    ready: bool,
    /// The current download reached the end of the resource.
    done: bool,
    error: Option<String>,
    /// Download generation; a download thread exits once it is not current.
    job: u64,
    /// The reader's position, for flow control.
    reader_pos: u64,
    content_type: Option<String>,
    closed: bool,
    /// Cancelled probe bodies still being drained (their connections are
    /// about to return to the pool).
    draining: u32,
}

impl StreamState {
    fn end(&self) -> u64 {
        self.base + self.data.len() as u64
    }
}

#[derive(Debug, Default)]
struct StreamShared {
    st: Mutex<StreamState>,
    cv: Condvar,
}

impl StreamShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, StreamState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Progressive `Read + Seek` over an HTTP resource for playback.
///
/// One open-ended request (`Range: bytes=N-`) per position streams into a
/// growing buffer on a background thread; reads return as soon as the bytes
/// they need have arrived, so the decoder starts on the first packets
/// instead of after a whole chunk. Seeking inside the buffered window (or a
/// little past its end) costs nothing; seeking elsewhere cancels the
/// download and starts a new range request at the new offset. Servers
/// without range support are read sequentially (a seek back restarts the
/// body and skips forward).
///
/// Memory is bounded: the first [`HEAD_BYTES`] are always kept, plus up to
/// [`KEEP_BEHIND`] behind and [`AHEAD_CAP`] ahead of the read position.
pub struct StreamReader {
    agent: ureq::Agent,
    url: String,
    auth: Option<String>,
    shared: std::sync::Arc<StreamShared>,
    pos: u64,
}

impl std::fmt::Debug for StreamReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.shared.lock();
        f.debug_struct("StreamReader")
            .field("len", &st.len)
            .field("pos", &self.pos)
            .field("ranges", &st.ranges)
            .finish_non_exhaustive()
    }
}

impl StreamReader {
    fn open(agent: ureq::Agent, url: &str) -> Result<Self, HttpError> {
        let (url, auth) = split_userinfo(url)?;
        let r = StreamReader {
            agent,
            url,
            auth,
            shared: std::sync::Arc::default(),
            pos: 0,
        };
        r.start(0, true);
        // Wait for the response headers: the decoder asks for the length
        // and seekability while probing.
        let mut st = r.shared.lock();
        let deadline = Instant::now() + READ_TIMEOUT;
        while !st.ready && Instant::now() < deadline {
            st = r
                .shared
                .cv
                .wait_timeout(st, Duration::from_millis(200))
                .map(|(g, _)| g)
                .unwrap_or_else(|e| e.into_inner().0);
        }
        if let Some(e) = st.error.clone().filter(|_| st.data.is_empty()) {
            return Err(HttpError::Url(e));
        }
        if !st.ready {
            return Err(HttpError::Url(format!("{}: no response", r.url)));
        }
        drop(st);
        Ok(r)
    }

    pub fn content_type(&self) -> Option<String> {
        self.shared.lock().content_type.clone()
    }

    pub fn len(&self) -> Option<u64> {
        self.shared.lock().len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }

    /// Seekable when the length is known; without range support a seek
    /// back is served by restarting the body.
    pub fn is_seekable(&self) -> bool {
        self.len().is_some()
    }

    /// Bytes `first..=last` with one bounded request.
    fn fetch(&self, first: u64, last: u64) -> io::Result<Vec<u8>> {
        fetch_range(&self.agent, &self.url, self.auth.as_deref(), first, last)
    }

    /// Starts a download at `start` (a new job; the previous one stops).
    fn start(&self, start: u64, first: bool) {
        tracing::debug!(offset = start, first, "stream request");
        let job = {
            let mut st = self.shared.lock();
            st.job += 1;
            st.done = false;
            st.error = None;
            st.base = start;
            st.data.clear();
            if !first {
                // Only the head survives a restart.
                st.data.shrink_to(PIECE * 8);
            }
            st.job
        };
        self.shared.cv.notify_all();
        let (agent, url, auth) = (self.agent.clone(), self.url.clone(), self.auth.clone());
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("tonearm-stream".into())
            .spawn(move || download(&shared, &agent, &url, auth.as_deref(), start, job, first));
        if let Err(e) = spawned {
            let mut st = self.shared.lock();
            st.error = Some(format!("cannot start download: {e}"));
            st.ready = true;
            self.shared.cv.notify_all();
        }
    }
}

/// Body of one download job. Appends to the shared buffer until the end of
/// the resource, an error, or the job is superseded.
///
/// After a seek (a job that is not the first, on a server with ranges) the
/// first request is bounded to [`PROBE_WINDOW`]: decoders seek by probing
/// (FLAC bisects), and an abandoned bounded body is drained in a few ms so
/// its keep-alive connection returns to the pool. Each probe then costs one
/// round trip instead of a new TCP + TLS connection (~0.3-0.5 s through a
/// tunnel). When the window is read through, an open-ended request
/// continues from its end on the same connection.
fn download(
    shared: &std::sync::Arc<StreamShared>,
    agent: &ureq::Agent,
    url: &str,
    auth: Option<&str>,
    start: u64,
    job: u64,
    first: bool,
) {
    let current = |st: &StreamState| st.job == job && !st.closed;
    let fail = |msg: String| {
        let mut st = shared.lock();
        if current(&st) {
            st.error = Some(msg);
            st.ready = true;
            shared.cv.notify_all();
        }
    };
    let mut urgent = Some(AudioFetch::begin());
    let (ranges, len) = {
        let st = shared.lock();
        (st.ranges, st.len)
    };
    let mut at = start;
    let mut window = (!first && ranges).then_some(PROBE_WINDOW);
    // A cancelled probe is finishing on a keep-alive connection: waiting a
    // few ms for it beats a new connection (a TCP + TLS handshake).
    {
        let mut st = shared.lock();
        let until = Instant::now() + Duration::from_millis(300);
        while st.draining > 0 && current(&st) && Instant::now() < until {
            st = shared
                .cv
                .wait_timeout(st, Duration::from_millis(20))
                .map(|(g, _)| g)
                .unwrap_or_else(|e| e.into_inner().0);
        }
    }
    let mut piece = vec![0u8; PIECE];
    loop {
        let range = match window {
            Some(w) => {
                let last = len.map_or(at + w, |l| (at + w).min(l)).saturating_sub(1);
                format!("bytes={at}-{last}")
            }
            None => format!("bytes={at}-"),
        };
        let mut req = agent.get(url).header("Range", range);
        if let Some(a) = auth {
            req = req.header("Authorization", a);
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(e) => return fail(format!("{url}: {e}")),
        };
        let ranged = resp.status().as_u16() == 206;
        if !ranged {
            window = None;
        }
        // A server that ignores the range sends the whole body: skip to `at`.
        let mut skip = if ranged { 0 } else { at };
        {
            let mut st = shared.lock();
            // Cancelled while waiting for the response: an open-ended body is
            // dropped; a probe is drained below.
            if !current(&st) && window.is_none() {
                return;
            }
            if first && at == start {
                st.ranges = ranged;
                st.content_type = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                st.len = if ranged {
                    resp.headers()
                        .get("content-range")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.rsplit('/').next())
                        .and_then(|t| t.parse().ok())
                } else {
                    resp.body().content_length().or_else(|| {
                        resp.headers()
                            .get("content-length")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.parse().ok())
                    })
                };
            }
            st.ready = true;
            if first && at == start && st.ranges && st.len.is_some_and(|l| l > HEAD_BYTES as u64) {
                st.tail_pending = true;
                let base = st.len.unwrap_or(0).saturating_sub(TAIL_BYTES);
                let last = st.len.unwrap_or(1) - 1;
                let (agent, url, auth) = (agent.clone(), url.to_owned(), auth.map(str::to_owned));
                prefetch_tail(shared.clone(), agent, url, auth, base, last);
            }
            shared.cv.notify_all();
        }
        let mut body = resp.into_body().into_reader();
        loop {
            let n = match body.read(&mut piece) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => return fail(format!("{url}: {e}")),
            };
            let mut bytes = &piece[..n];
            if skip > 0 {
                let k = (skip as usize).min(bytes.len());
                skip -= k as u64;
                bytes = &bytes[k..];
                if bytes.is_empty() {
                    continue;
                }
            }
            let mut st = shared.lock();
            if !current(&st) {
                if window.is_some() {
                    // Small: finish it so the connection is reused.
                    st.draining += 1;
                    drop(st);
                    while matches!(body.read(&mut piece), Ok(n) if n > 0) {}
                    drop(body);
                    shared.lock().draining -= 1;
                    shared.cv.notify_all();
                }
                return;
            }
            // The head cache.
            let end = st.end();
            if (end as usize) < HEAD_BYTES && st.head.len() as u64 == end {
                let take = (HEAD_BYTES - end as usize).min(bytes.len());
                st.head.extend_from_slice(&bytes[..take]);
            }
            st.data.extend_from_slice(bytes);
            at += bytes.len() as u64;
            // Drop what is far behind the reader.
            let behind = st.reader_pos.saturating_sub(st.base) as usize;
            if behind > KEEP_BEHIND * 2 {
                let k = behind - KEEP_BEHIND;
                st.data.drain(..k);
                st.base += k as u64;
            }
            shared.cv.notify_all();
            // Flow control and priority.
            loop {
                let ahead = st.end().saturating_sub(st.reader_pos) as usize;
                if ahead < URGENT_AHEAD {
                    urgent.get_or_insert_with(AudioFetch::begin);
                } else {
                    urgent = None;
                }
                if !current(&st) {
                    return;
                }
                if ahead > AHEAD_CAP {
                    st = shared
                        .cv
                        .wait_timeout(st, Duration::from_millis(500))
                        .map(|(g, _)| g)
                        .unwrap_or_else(|e| e.into_inner().0);
                    continue;
                }
                break;
            }
            drop(st);
            // Well ahead: yield the link to a stream that is about to starve
            // (the current item while this one is the next).
            if urgent.is_none() && audio_fetching() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // The body ended: the probe window (continue open-ended from its
        // end) or the resource.
        let more = window.is_some() && len.is_none_or(|l| at < l);
        if more {
            // Continue only once the decoder reads on (sequential playback),
            // not after a probe it has already left (the next seek would
            // cut the open-ended body and its connection).
            let mut st = shared.lock();
            loop {
                if !current(&st) {
                    return;
                }
                if st.reader_pos + PROBE_WINDOW / 2 >= at {
                    break;
                }
                st = shared
                    .cv
                    .wait_timeout(st, Duration::from_millis(200))
                    .map(|(g, _)| g)
                    .unwrap_or_else(|e| e.into_inner().0);
            }
            drop(st);
            window = None;
            continue;
        }
        let mut st = shared.lock();
        if current(&st) {
            st.done = true;
            shared.cv.notify_all();
        }
        return;
    }
}

/// Fetches the tail on its own connection, alongside the download.
fn prefetch_tail(
    shared: std::sync::Arc<StreamShared>,
    agent: ureq::Agent,
    url: String,
    auth: Option<String>,
    first: u64,
    last: u64,
) {
    let run = move || {
        let got = fetch_range(&agent, &url, auth.as_deref(), first, last);
        let mut st = shared.lock();
        st.tail_pending = false;
        if let Ok(t) = got {
            st.tail_base = first;
            st.tail = t;
        }
        shared.cv.notify_all();
    };
    let spawned = std::thread::Builder::new()
        .name("tonearm-stream-tail".into())
        .spawn(run);
    if spawned.is_err() {
        // The tail is fetched on demand instead.
        tracing::debug!("cannot start the tail prefetch");
    }
}

/// Bytes `first..=last` with one bounded request.
fn fetch_range(
    agent: &ureq::Agent,
    url: &str,
    auth: Option<&str>,
    first: u64,
    last: u64,
) -> io::Result<Vec<u8>> {
    tracing::debug!(first, last, "stream tail request");
    let mut req = agent
        .get(url)
        .header("Range", format!("bytes={first}-{last}"));
    if let Some(a) = auth {
        req = req.header("Authorization", a);
    }
    let resp = req.call().map_err(io::Error::other)?;
    if resp.status().as_u16() != 206 {
        return Err(io::Error::other("range not honoured"));
    }
    resp.into_body().read_to_vec().map_err(io::Error::other)
}

impl Drop for StreamReader {
    fn drop(&mut self) {
        let mut st = self.shared.lock();
        st.closed = true;
        drop(st);
        self.shared.cv.notify_all();
    }
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let deadline = Instant::now() + READ_TIMEOUT;
        let mut restarted = false;
        let mut tail_tried = false;
        let tail_deadline = Instant::now() + TAIL_WAIT;
        let mut st = self.shared.lock();
        loop {
            let pos = self.pos;
            // The tail cache: tag and index reads at the end. Not a reading
            // position: flow control keeps following the decoder.
            let in_window = pos >= st.base && pos < st.end();
            if !in_window && pos >= st.tail_base && pos < st.tail_base + st.tail.len() as u64 {
                let off = (pos - st.tail_base) as usize;
                let n = out.len().min(st.tail.len() - off);
                out[..n].copy_from_slice(&st.tail[off..off + n]);
                self.pos += n as u64;
                return Ok(n);
            }
            // The head cache serves the start of the resource.
            if (pos as usize) < st.head.len() && (pos < st.base || pos >= st.end()) {
                let off = pos as usize;
                let n = out.len().min(st.head.len() - off);
                out[..n].copy_from_slice(&st.head[off..off + n]);
                self.pos += n as u64;
                st.reader_pos = self.pos;
                return Ok(n);
            }
            if pos >= st.base && pos < st.end() {
                let off = (pos - st.base) as usize;
                let n = out.len().min(st.data.len() - off);
                out[..n].copy_from_slice(&st.data[off..off + n]);
                self.pos += n as u64;
                st.reader_pos = self.pos;
                drop(st);
                self.shared.cv.notify_all();
                return Ok(n);
            }
            if st.len.is_some_and(|l| pos >= l) {
                return Ok(0);
            }
            let downloading = !st.done && st.error.is_none();
            if pos >= st.base && downloading && pos - st.end() <= WAIT_GAP {
                // Coming soon: wait for the download.
                st.reader_pos = pos;
                self.shared.cv.notify_all();
                if Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "stream stalled"));
                }
                st = self
                    .shared
                    .cv
                    .wait_timeout(st, Duration::from_millis(200))
                    .map(|(g, _)| g)
                    .unwrap_or_else(|e| e.into_inner().0);
                continue;
            }
            if st.done && pos >= st.end() && pos >= st.base {
                return Ok(0); // the body ended early (unknown length)
            }
            // Near the end: the tail prefetch is on its way. Bounded: a
            // server that answers one request at a time would hold it until
            // the main body ends; then the download moves here instead.
            if st.tail_pending
                && !tail_tried
                && st.len.is_some_and(|l| pos >= l.saturating_sub(TAIL_BYTES))
            {
                if Instant::now() >= tail_deadline {
                    tail_tried = true;
                    continue;
                }
                st = self
                    .shared
                    .cv
                    .wait_timeout(st, Duration::from_millis(200))
                    .map(|(g, _)| g)
                    .unwrap_or_else(|e| e.into_inner().0);
                continue;
            }
            // Near the end: fetch the tail on the side, keep the download.
            if let Some(len) = st.len
                && st.ranges
                && !tail_tried
                && pos >= len.saturating_sub(TAIL_BYTES)
                && pos > st.end() + WAIT_GAP
            {
                tail_tried = true;
                drop(st);
                let base = len.saturating_sub(TAIL_BYTES);
                let tail = self.fetch(base, len - 1);
                st = self.shared.lock();
                if let Ok(t) = tail {
                    st.tail_base = base;
                    st.tail = t;
                }
                continue;
            }
            // Outside the window (a seek), or the download failed where we
            // need data: a new request from here, once per read.
            if restarted {
                let e = st
                    .error
                    .clone()
                    .unwrap_or_else(|| "stream restart failed".into());
                return Err(io_err(e));
            }
            restarted = true;
            st.reader_pos = pos;
            drop(st);
            self.start(pos, false);
            st = self.shared.lock();
        }
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => match self.len() {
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
        // Lazy: the next read decides between the buffer, a short wait and
        // a new request, so a burst of seeks costs nothing.
        self.pos = target as u64;
        Ok(self.pos)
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
