//! SMB 2/3 shares (A01 §3.3), through the pure-Rust `smb` client.
//!
//! * One share per provider, optional sub-folder and extra folders inside it.
//!   SMB1 and anonymous access are not supported (the spec requires both refusals).
//! * Listing walks folders with `QUERY_DIRECTORY`; change detection uses size
//!   and last-write time like local folders.
//! * [`SmbReader`] gives `Read + Seek` over positional reads, used for tag
//!   reading and for playback (`smb://` locators in the app's opener).
//!
//! The client is async; a small private runtime runs it behind this
//! module's synchronous API.

use crate::CancelFlag;
use crate::sync::{Ingest, Phase, Progress, SyncMode, SyncReport};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use smb::{
    Client, ClientConfig, Directory, FileAccessMask, FileCreateArgs, FileFullDirectoryInformation,
    GetLen, ReadAt, UncPath,
};
use std::collections::VecDeque;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use tonearm_core::model::{MediaKind, Provider, TagOptions};
use tonearm_library::Database;
use tonearm_library::tags::{FileFacts, is_audio_path, read_track};

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("tonearm-smb")
            .enable_all()
            .build()
            .expect("SMB runtime")
    })
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SmbConfig {
    /// Server name or IP (NetBIOS names work where the network resolves them).
    pub host: String,
    pub share: String,
    /// Sub-folder inside the share (`Music/Albums`), empty = share root.
    pub folder: String,
    /// More folders inside the same share.
    pub folders: Vec<String>,
    pub username: String,
    pub exclude: Vec<String>,
    pub min_duration_ms: Option<u64>,
    pub tags: TagOptions,
}

#[derive(Debug, thiserror::Error)]
pub enum SmbError {
    #[error("SMB: {0}")]
    Smb(String),
    #[error("wrong username or password")]
    Auth,
    #[error("anonymous access is not supported; enter a username and password")]
    Anonymous,
    #[error(transparent)]
    Library(#[from] tonearm_library::LibraryError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

fn smb_err(e: smb::Error) -> SmbError {
    let s = e.to_string();
    if s.contains("LOGON_FAILURE")
        || s.contains("ACCESS_DENIED")
        || s.to_ascii_lowercase().contains("logon")
    {
        SmbError::Auth
    } else {
        SmbError::Smb(s)
    }
}

impl SmbConfig {
    pub fn from_json(v: &Value) -> Result<Self, SmbError> {
        let c: SmbConfig =
            serde_json::from_value(v.clone()).map_err(|e| SmbError::Config(e.to_string()))?;
        if c.host.trim().is_empty() || c.share.trim().is_empty() {
            return Err(SmbError::Config("server and share are required".into()));
        }
        if c.username.is_empty() {
            return Err(SmbError::Anonymous);
        }
        Ok(c)
    }

    fn share_unc(&self) -> Result<UncPath, SmbError> {
        UncPath::from_str(&format!(
            r"\\{}\{}",
            self.host.trim(),
            self.share.trim().trim_matches(['/', '\\'])
        ))
        .map_err(|e| SmbError::Config(format!("{e:?}")))
    }

    /// Folders to scan, as `/`-separated paths inside the share (empty = root).
    pub fn roots(&self) -> Vec<String> {
        let mut r = vec![norm(&self.folder)];
        r.extend(self.folders.iter().map(|f| norm(f)));
        r.dedup();
        r
    }
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_matches('/').to_owned()
}

/// A connected share.
struct Share {
    client: Client,
    unc: UncPath,
}

impl Share {
    fn connect(cfg: &SmbConfig, password: &str) -> Result<Share, SmbError> {
        let unc = cfg.share_unc()?;
        let client = Client::new(ClientConfig::default());
        runtime()
            .block_on(client.share_connect(&unc, &cfg.username, password.to_owned()))
            .map_err(smb_err)?;
        Ok(Share { client, unc })
    }

    fn path(&self, rel: &str) -> UncPath {
        self.unc.clone().with_path(&rel.replace('/', "\\"))
    }

    /// Direct children of `rel`: (name, is_dir, size, mtime_ms).
    fn list(&self, rel: &str) -> Result<Vec<(String, bool, u64, i64)>, SmbError> {
        runtime().block_on(async {
            let dir = self
                .client
                .create_file(&self.path(rel), &FileCreateArgs::make_list_dir())
                .await
                .map_err(smb_err)?
                .unwrap_dir();
            let dir = Arc::new(dir);
            let mut out = Vec::new();
            {
                let mut stream = Directory::query::<FileFullDirectoryInformation>(&dir, "*")
                    .await
                    .map_err(smb_err)?;
                while let Some(e) = stream.next().await {
                    let e = e.map_err(smb_err)?;
                    let name = e.file_name.to_string();
                    if name == "." || name == ".." {
                        continue;
                    }
                    let mtime = std::time::SystemTime::from(e.last_write_time)
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    out.push((name, e.file_attributes.directory(), e.end_of_file, mtime));
                }
            }
            let _ = dir.close().await;
            Ok(out)
        })
    }

    fn open(&self, rel: &str) -> Result<SmbReader, SmbError> {
        let file = runtime()
            .block_on(self.client.create_file(
                &self.path(rel),
                &FileCreateArgs::make_open_existing(FileAccessMask::new().with_generic_read(true)),
            ))
            .map_err(smb_err)?
            .unwrap_file();
        let len = runtime().block_on(file.get_len()).map_err(smb_err)?;
        Ok(SmbReader {
            file: Arc::new(file),
            len,
            pos: 0,
        })
    }
}

/// `Read + Seek` over an SMB file.
pub struct SmbReader {
    file: Arc<smb::File>,
    len: u64,
    pos: u64,
}

impl std::fmt::Debug for SmbReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmbReader")
            .field("len", &self.len)
            .field("pos", &self.pos)
            .finish()
    }
}

impl SmbReader {
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Read for SmbReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(1 << 20).min((self.len - self.pos) as usize);
        let n = runtime()
            .block_on(self.file.read_at(&mut buf[..want], self.pos))
            .map_err(|e| io::Error::other(e.to_string()))?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SmbReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let t = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => self.len as i64 + d,
        };
        if t < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = t as u64;
        Ok(self.pos)
    }
}

/// Checks the connection; returns the number of entries in the first folder.
pub fn test(cfg: &SmbConfig, password: &str) -> Result<usize, SmbError> {
    let share = Share::connect(cfg, password)?;
    Ok(share.list(&cfg.roots()[0])?.len())
}

pub fn sync(
    db: &Database,
    provider: &Provider,
    password: &str,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, SmbError> {
    let cfg = SmbConfig::from_json(&provider.config)?;
    let share = Share::connect(&cfg, password)?;
    let mut ingest = Ingest::new(db, provider.id, mode)?;
    let (mut complete, mut cancelled) = (true, false);
    let excluded = |p: &str| cfg.exclude.iter().any(|x| p.starts_with(&norm(x)));
    'roots: for root in cfg.roots() {
        let name = if root.is_empty() {
            cfg.share.clone()
        } else {
            root.rsplit('/').next().unwrap_or(&root).to_owned()
        };
        let lib = db.upsert_library(provider.id, &format!("/{root}"), &name, MediaKind::Music)?;
        let mut queue = VecDeque::from([root.clone()]);
        while let Some(folder) = queue.pop_front() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'roots;
            }
            let entries = match share.list(&folder) {
                Ok(e) => e,
                Err(e @ SmbError::Auth) => return Err(e),
                Err(e) => {
                    complete = false;
                    ingest.fail(&folder, e.to_string());
                    continue;
                }
            };
            for (name, is_dir, size, mtime) in entries {
                let rel = if folder.is_empty() {
                    name
                } else {
                    format!("{folder}/{name}")
                };
                if excluded(&rel) {
                    continue;
                }
                if is_dir {
                    queue.push_back(rel);
                    continue;
                }
                let id = format!("/{rel}");
                if !is_audio_path(Path::new(&rel)) || ingest.unchanged(&id, Some(size), Some(mtime))
                {
                    continue;
                }
                let facts = FileFacts {
                    provider_id: provider.id,
                    library_id: Some(lib.id),
                    remote_id: &id,
                    path: Path::new(&id),
                    size,
                    mtime_ms: mtime,
                };
                let parsed = share.open(&rel).map_err(|e| e.to_string()).and_then(|r| {
                    read_track(BufReader::with_capacity(128 * 1024, r), &facts, &cfg.tags)
                        .map_err(|e| e.to_string())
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
                    Err(e) => ingest.fail(&id, e),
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

/// `smb://user:password@host/share/path` for a synced file (remote id = `/path`).
pub fn locator(cfg: &SmbConfig, password: &str, remote_id: &str) -> String {
    let enc = |s: &str| {
        url::form_urlencoded::byte_serialize(s.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    };
    let path: Vec<String> = remote_id
        .trim_start_matches('/')
        .split('/')
        .map(enc)
        .collect();
    format!(
        "smb://{}:{}@{}/{}/{}",
        enc(&cfg.username),
        enc(password),
        cfg.host.trim(),
        enc(cfg.share.trim().trim_matches(['/', '\\'])),
        path.join("/")
    )
}

/// Opens an `smb://` locator for playback.
pub fn open_locator(locator: &str) -> Result<SmbReader, SmbError> {
    let u = url::Url::parse(locator).map_err(|e| SmbError::Config(e.to_string()))?;
    let dec = |s: &str| {
        url::form_urlencoded::parse(format!("x={s}").as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    };
    let mut segs: Vec<String> = u
        .path_segments()
        .map(|s| s.map(dec).collect())
        .unwrap_or_default();
    if segs.is_empty() {
        return Err(SmbError::Config("no share in the locator".into()));
    }
    let share = segs.remove(0);
    let cfg = SmbConfig {
        host: u.host_str().unwrap_or("").to_owned(),
        share,
        username: dec(u.username()),
        ..Default::default()
    };
    let share = Share::connect(&cfg, &dec(u.password().unwrap_or("")))?;
    share.open(&segs.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_locators() {
        assert!(matches!(
            SmbConfig::from_json(&serde_json::json!({"host": "nas", "share": "music"})),
            Err(SmbError::Anonymous)
        ));
        let cfg = SmbConfig::from_json(&serde_json::json!({
            "host": "NAS", "share": "music", "folder": "\\Albums\\", "folders": ["Live/"], "username": "ann"
        }))
        .unwrap();
        assert_eq!(cfg.roots(), ["Albums", "Live"]);
        let loc = locator(&cfg, "p@ss w", "/Albums/Café/01 a.flac");
        assert_eq!(
            loc,
            "smb://ann:p%40ss%20w@NAS/music/Albums/Caf%C3%A9/01%20a.flac"
        );
        let u = url::Url::parse(&loc).unwrap();
        assert_eq!(u.host_str(), Some("NAS"));
    }
}
