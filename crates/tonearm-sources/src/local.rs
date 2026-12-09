//! Local filesystem provider (A01 §3.2, folder mode).
//!
//! Sync algorithm:
//!
//! 1. Make sure each configured root has a `source_library` row.
//! 2. Walk every reachable root, skipping excluded folders and non-audio files.
//! 3. Compare each file's size and mtime with the stored fingerprint; read tags
//!    only for new or changed files (or for all files on a full sync).
//! 4. Commit upserts in batches, so an interrupted scan keeps its progress and
//!    the next sync continues where it stopped.
//! 5. Remove tracks whose files disappeared, **but only under roots that were
//!    reachable**: an unplugged drive or unmounted share never empties the library.
//! 6. Optionally prune empty albums/artists/genres, then record sync state.

use crate::CancelFlag;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;
use tonearm_core::model::{MediaKind, TagOptions, TrackInput};
use tonearm_core::{LibraryId, ProviderId, settings};
use tonearm_library::tags::{FileFacts, TagError, is_audio_path, read_track};
use tonearm_library::{Database, LibraryError, SyncState};

/// Commit size: large enough to amortise transactions, small enough that a
/// killed process loses little work.
pub const BATCH: usize = 200;
/// Per-file errors kept in a report (the count is always exact).
pub const MAX_REPORTED_ERRORS: usize = 50;

/// One scanned folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalRoot {
    pub path: PathBuf,
    #[serde(default = "music")]
    pub media_kind: MediaKind,
}

fn music() -> MediaKind {
    MediaKind::Music
}

/// Provider configuration, stored as the provider's `config` JSON.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalConfig {
    pub roots: Vec<LocalRoot>,
    /// Folders (and their subfolders) excluded from the library.
    pub exclude: Vec<PathBuf>,
    /// Tracks shorter than this are not imported (A01 §3.1).
    pub min_duration_ms: Option<u64>,
    pub tags: TagOptions,
}

impl LocalConfig {
    pub fn from_json(v: &serde_json::Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(v.clone())
    }

    fn is_excluded(&self, p: &Path) -> bool {
        self.exclude.iter().any(|e| p.starts_with(e))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncMode {
    /// Re-read only new or changed files.
    #[default]
    Differential,
    /// Re-read every file (long-press sync, A01 §5.1).
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Walking,
    Reading,
    Removing,
    Finished,
}

/// Progress callback payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub files_found: usize,
    pub files_processed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncReport {
    pub files_found: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped_short: usize,
    pub failed: usize,
    /// First [`MAX_REPORTED_ERRORS`] failures: (path, reason).
    pub errors: Vec<(PathBuf, String)>,
    /// Roots that could not be read; their tracks were kept.
    pub unavailable_roots: Vec<PathBuf>,
    pub pruned: usize,
    pub cancelled: bool,
}

impl SyncReport {
    fn fail(&mut self, path: &Path, reason: String) {
        self.failed += 1;
        if self.errors.len() < MAX_REPORTED_ERRORS {
            self.errors.push((path.to_owned(), reason));
        }
    }

    /// `ok`, `partial` (errors or unavailable roots) or `cancelled`.
    pub fn result(&self) -> &'static str {
        if self.cancelled {
            "cancelled"
        } else if self.failed > 0 || !self.unavailable_roots.is_empty() {
            "partial"
        } else {
            "ok"
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "{} found, {} added, {} updated, {} unchanged, {} removed, {} failed, {} too short{}",
            self.files_found,
            self.added,
            self.updated,
            self.unchanged,
            self.removed,
            self.failed,
            self.skipped_short,
            if self.unavailable_roots.is_empty() {
                String::new()
            } else {
                format!(", {} folder(s) unavailable", self.unavailable_roots.len())
            }
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error("provider {0} is not a local provider")]
    WrongKind(ProviderId),
    #[error("invalid local provider configuration: {0}")]
    Config(#[from] serde_json::Error),
}

fn mtime_ms(m: &std::fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn root_available(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok()
}

/// Runs a sync of a local provider. See the module docs for the algorithm.
pub fn sync(
    db: &Database,
    provider: ProviderId,
    mode: SyncMode,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport, LocalError> {
    let p = db.get_provider(provider)?;
    if p.kind != tonearm_core::model::ProviderKind::Local {
        return Err(LocalError::WrongKind(provider));
    }
    let cfg = LocalConfig::from_json(&p.config)?;
    let mut report = SyncReport::default();

    // 1. Libraries and reachable roots.
    let mut roots: Vec<(PathBuf, LibraryId)> = Vec::new();
    for r in &cfg.roots {
        let name = r
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("/")
            .to_owned();
        let lib = db.upsert_library(provider, &r.path.to_string_lossy(), &name, r.media_kind)?;
        if root_available(&r.path) {
            roots.push((r.path.clone(), lib.id));
        } else {
            tracing::warn!(root = %r.path.display(), "local root unavailable; keeping its tracks");
            report.unavailable_roots.push(r.path.clone());
        }
    }

    // 2. Walk.
    let mut files: Vec<(PathBuf, LibraryId, std::fs::Metadata)> = Vec::new();
    for (root, lib) in &roots {
        let walker = walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| !cfg.is_excluded(e.path()));
        for entry in walker {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            match entry {
                Ok(e) if e.file_type().is_file() && is_audio_path(e.path()) => match e.metadata() {
                    Ok(m) => files.push((e.into_path(), *lib, m)),
                    Err(err) => report.fail(e.path(), err.to_string()),
                },
                Ok(_) => {}
                Err(err) => {
                    let path = err
                        .path()
                        .map(Path::to_owned)
                        .unwrap_or_else(|| root.clone());
                    report.fail(&path, err.to_string());
                }
            }
        }
        progress(Progress {
            phase: Phase::Walking,
            files_found: files.len(),
            files_processed: 0,
        });
    }
    report.files_found = files.len();

    // 3–4. Read changed files and commit in batches.
    let known = db.track_fingerprints(provider)?;
    let mut seen: HashSet<String> = HashSet::with_capacity(files.len());
    let mut batch: Vec<TrackInput> = Vec::with_capacity(BATCH);
    let mut too_short: Vec<String> = Vec::new();
    let flush = |batch: &mut Vec<TrackInput>, report: &mut SyncReport| -> Result<(), LocalError> {
        if batch.is_empty() {
            return Ok(());
        }
        for o in db.upsert_tracks(batch)? {
            if o.inserted {
                report.added += 1;
            } else {
                report.updated += 1;
            }
        }
        batch.clear();
        Ok(())
    };
    for (i, (path, lib, meta)) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let remote_id = path.to_string_lossy().into_owned();
        seen.insert(remote_id.clone());
        let size = meta.len();
        let mtime = mtime_ms(meta);
        if mode == SyncMode::Differential
            && let Some(fp) = known.get(&remote_id)
            && fp.size == Some(size)
            && fp.mtime_ms == Some(mtime)
        {
            report.unchanged += 1;
            continue;
        }
        let facts = FileFacts {
            provider_id: provider,
            library_id: Some(*lib),
            remote_id: &remote_id,
            path,
            size,
            mtime_ms: mtime,
        };
        let parsed = File::open(path)
            .map_err(TagError::from)
            .and_then(|f| read_track(BufReader::new(f), &facts, &cfg.tags));
        match parsed {
            Ok(t)
                if cfg
                    .min_duration_ms
                    .is_some_and(|min| t.duration_ms.is_some_and(|d| d < min)) =>
            {
                report.skipped_short += 1;
                if known.contains_key(&remote_id) {
                    too_short.push(remote_id);
                }
            }
            Ok(t) => {
                batch.push(t);
                if batch.len() >= BATCH {
                    flush(&mut batch, &mut report)?;
                }
            }
            Err(e) => report.fail(path, e.to_string()),
        }
        if i % 50 == 0 {
            progress(Progress {
                phase: Phase::Reading,
                files_found: files.len(),
                files_processed: i + 1,
            });
        }
    }
    flush(&mut batch, &mut report)?;

    // 5. Removals: never after a cancelled walk, never under unavailable roots.
    if !report.cancelled {
        progress(Progress {
            phase: Phase::Removing,
            files_found: files.len(),
            files_processed: files.len(),
        });
        let configured: Vec<&Path> = cfg.roots.iter().map(|r| r.path.as_path()).collect();
        let gone: Vec<String> = known
            .keys()
            .filter(|rid| !seen.contains(*rid))
            .filter(|rid| {
                let p = Path::new(rid.as_str());
                let under_unavailable = report.unavailable_roots.iter().any(|u| p.starts_with(u));
                let under_any_root = configured.iter().any(|r| p.starts_with(r));
                // Keep tracks of unreachable roots; drop tracks of removed roots and excluded folders.
                !under_unavailable || !under_any_root
            })
            .cloned()
            .chain(too_short)
            .collect();
        report.removed = db.delete_tracks(provider, &gone)?;
        if db.setting(&settings::PRUNE_EMPTY_AFTER_SYNC)? {
            report.pruned = db.prune_orphans()?;
        }
    }

    // 6. Sync state.
    let mut state = db.sync_state(provider)?;
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if !report.cancelled {
        match mode {
            SyncMode::Full => state.last_full_at = Some(now),
            SyncMode::Differential => state.last_diff_at = Some(now),
        }
    }
    state.last_result = Some(report.result().to_owned());
    state.last_message = Some(report.summary());
    db.set_sync_state(
        provider,
        &SyncState {
            cursor: None,
            ..state
        },
    )?;
    progress(Progress {
        phase: Phase::Finished,
        files_found: files.len(),
        files_processed: files.len(),
    });
    tracing::info!(provider = %provider, result = report.result(), "{}", report.summary());
    Ok(report)
}
