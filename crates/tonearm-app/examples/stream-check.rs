//! Streaming diagnostics against the configured Navidrome/Jellyfin sources,
//! with the app's stored credentials (never printed):
//!
//! ```text
//! stream-check DATA_DIR [TRACKS_PER_CODEC] [--transcode opus|mp3 [KBPS]] [--at MS]
//! ```
//!
//! For a few tracks of each codec it measures the link (time to response
//! headers, to the first 64 KB, sustained throughput over ~3 s) and the
//! engine's time to first audio (load → first frames handed to a real-time
//! null device), with the progressive reader and with the old chunked one.
//! `--transcode` asks Subsonic servers for a transcoded stream instead.
//!
//! Only codecs, sizes and timings are printed: no URLs, names or tokens.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::sources::{AppOpener, SecretStore, stream_locator};
use tonearm_core::model::{LibraryFilter, Page, ProviderKind, SortOrder, TrackSort};
use tonearm_library::Database;
use tonearm_playback::output::NullOutput;
use tonearm_playback::symphonia::core::io::MediaSource;
use tonearm_playback::{Engine, EngineConfig, Event, MediaOpener, PlayItem};
use tonearm_sources::http::{Client, RangeReader};

/// The pre-progressive reader, for "before" numbers.
#[derive(Default)]
struct Chunked(Client);

struct ChunkedMedia(std::sync::Mutex<RangeReader>);
impl Read for ChunkedMedia {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.get_mut().unwrap().read(b)
    }
}
impl std::io::Seek for ChunkedMedia {
    fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.get_mut().unwrap().seek(p)
    }
}
impl MediaSource for ChunkedMedia {
    fn is_seekable(&self) -> bool {
        self.0.lock().unwrap().is_seekable()
    }
    fn byte_len(&self) -> Option<u64> {
        self.0.lock().unwrap().len()
    }
}
impl MediaOpener for Chunked {
    fn open(&self, locator: &str) -> std::io::Result<Box<dyn MediaSource>> {
        let r = self
            .0
            .chunked_stream(locator)
            .map_err(std::io::Error::other)?;
        Ok(Box::new(ChunkedMedia(std::sync::Mutex::new(r))))
    }
}

/// Load → first frames handed to a real-time device (ms), or the error.
fn first_audio(
    opener: Arc<dyn MediaOpener>,
    locator: &str,
    ext: Option<String>,
    at_ms: u64,
) -> String {
    let (e, rx) = Engine::start(
        Box::new(NullOutput::new(48_000)),
        opener,
        EngineConfig::default(),
    )
    .expect("engine");
    let t = Instant::now();
    e.load(
        PlayItem {
            key: 1,
            locator: locator.to_owned(),
            extension: ext,
            allow_crossfade: false,
            gain_mb: 0,
        },
        at_ms,
        true,
    );
    let out = loop {
        if e.stats().frames_out > 0 {
            break format!("{:>5} ms", t.elapsed().as_millis());
        }
        if let Ok(Event::Error { message, .. }) = rx.try_recv() {
            break format!("error: {}", message.split(':').next().unwrap_or("?"));
        }
        if t.elapsed() > Duration::from_secs(20) {
            break "> 20 s".into();
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    e.shutdown();
    out
}

fn link(locator: &str) -> String {
    let t = Instant::now();
    let Ok(mut r) = Client::default().stream(locator) else {
        return "open failed".into();
    };
    let headers = t.elapsed();
    let mut b = vec![0u8; 64 * 1024];
    if r.read_exact(&mut b).is_err() {
        return "read failed".into();
    }
    let first = t.elapsed();
    let t2 = Instant::now();
    let mut n = 0usize;
    let mut buf = vec![0u8; 256 * 1024];
    while t2.elapsed() < Duration::from_secs(3) {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    let mbps = n as f64 / t2.elapsed().as_secs_f64() / 1e6;
    format!(
        "headers {:>4} ms, 64 KB {:>4} ms, {:.2} MB/s",
        headers.as_millis(),
        first.as_millis(),
        mbps
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = Path::new(args.first().ok_or("usage: stream-check DATA_DIR [N]")?);
    let per_codec: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(2);
    // `--at MS`: start there (a resumed queue, a seek), not at 0.
    let at_ms: u64 = args
        .iter()
        .position(|a| a == "--at")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let transcode = args
        .iter()
        .position(|a| a == "--transcode")
        .and_then(|i| args.get(i + 1).cloned());
    let kbps: Option<u32> = args
        .iter()
        .position(|a| a == "--transcode")
        .and_then(|i| args.get(i + 2))
        .and_then(|s| s.parse().ok());
    let db = Database::open(data.join("library.db"))?;
    let secrets = SecretStore::open(data.join("secrets.json"));
    for mut p in db.providers()? {
        if !matches!(
            p.kind,
            ProviderKind::Subsonic | ProviderKind::Jellyfin | ProviderKind::Emby
        ) {
            continue;
        }
        if let Some(fmt) = &transcode {
            if p.kind != ProviderKind::Subsonic {
                continue;
            }
            p.config["transcode"] = fmt.clone().into();
            p.config["max_bitrate_kbps"] = kbps.into();
        }
        let secret = p.secret_ref.as_deref().and_then(|k| secrets.get(k));
        let filter = LibraryFilter {
            providers: vec![p.id],
            ..LibraryFilter::default()
        };
        let tracks = db.tracks(&filter, TrackSort::Title, SortOrder::Asc, Page::new(0, 500))?;
        println!(
            "== {} source ({} tracks){}",
            p.kind.as_str(),
            tracks.len(),
            transcode
                .as_ref()
                .map(|f| format!(", transcoded to {f}"))
                .unwrap_or_default()
        );
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        for t in &tracks {
            let codec = t
                .format
                .codec
                .clone()
                .or(t.format.container.clone())
                .unwrap_or_else(|| "?".into())
                .to_lowercase();
            let n = seen.entry(codec.clone()).or_default();
            if *n >= per_codec {
                continue;
            }
            *n += 1;
            let Some(loc) = stream_locator(&p, secret.as_deref(), t) else {
                continue;
            };
            let ext = if transcode.is_some() {
                transcode.clone()
            } else {
                t.path
                    .as_deref()
                    .and_then(|p| Path::new(p).extension())
                    .and_then(|e| e.to_str())
                    .map(str::to_owned)
            };
            println!(
                "{codec:>6} {:>5} kbps: {}",
                t.format.bitrate_kbps.unwrap_or(0),
                link(&loc)
            );
            let new = first_audio(Arc::new(AppOpener::default()), &loc, ext.clone(), at_ms);
            let old = first_audio(Arc::new(Chunked::default()), &loc, ext, at_ms);
            println!("              first audio: progressive {new}, chunked {old}");
        }
    }
    Ok(())
}
