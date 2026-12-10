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
pub use crate::sync::MAX_REPORTED_ERRORS;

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

pub use crate::sync::{Phase, Progress, SyncMode, SyncReport};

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

/// Bumped when the scanner reads tags differently, so existing libraries are
/// re-read once (stored in the provider's sync cursor).
pub const SCAN_REVISION: &str = "scan:2";

/// Album artist used for folders of mixed artists without album-artist tags.
pub const VARIOUS_ARTISTS: &str = "Various Artists";

/// Fills in the album artist of untagged albums, one folder at a time.
///
/// Files without an album-artist tag would otherwise be grouped by their
/// track artist, splitting a soundtrack or compilation into one album per
/// artist. Within a folder, tracks of the same album title:
/// * take the album artist another track of that album is tagged with;
/// * else the artists every track shares;
/// * else become a "Various Artists" compilation.
pub fn group_albums(tracks: &mut [TrackInput]) {
    use std::collections::HashMap;
    use tonearm_core::model::ArtistRole;
    use tonearm_core::text::name_key;
    let mut groups: HashMap<(String, Option<String>), Vec<usize>> = HashMap::new();
    for (i, t) in tracks.iter().enumerate() {
        if let Some(a) = &t.album {
            groups
                .entry((name_key(&a.title), a.mbid.clone()))
                .or_default()
                .push(i);
        }
    }
    for idx in groups.into_values() {
        let untagged: Vec<usize> = idx
            .iter()
            .copied()
            .filter(|&i| {
                tracks[i]
                    .album
                    .as_ref()
                    .is_some_and(|a| a.artists.is_empty())
            })
            .collect();
        if untagged.is_empty() || idx.len() < 2 {
            continue;
        }
        let tagged = idx
            .iter()
            .find_map(|&i| tracks[i].album.as_ref().filter(|a| !a.artists.is_empty()))
            .map(|a| (a.artists.clone(), a.compilation));
        let (artists, compilation) = tagged.unwrap_or_else(|| {
            let main = |t: &TrackInput| -> Vec<String> {
                t.artists
                    .iter()
                    .filter(|a| a.role == ArtistRole::Artist)
                    .map(|a| a.name.clone())
                    .collect()
            };
            let first = main(&tracks[idx[0]]);
            let common: Vec<String> = first
                .into_iter()
                .filter(|n| {
                    let k = name_key(n);
                    idx.iter()
                        .all(|&i| main(&tracks[i]).iter().any(|m| name_key(m) == k))
                })
                .collect();
            if common.is_empty() {
                (vec![VARIOUS_ARTISTS.to_owned()], true)
            } else {
                (common, false)
            }
        });
        for i in untagged {
            if let Some(a) = tracks[i].album.as_mut() {
                a.artists = artists.clone();
                a.compilation |= compilation;
            }
        }
    }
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
    // A library built by an older scanner is re-read once in full.
    let previous = db.sync_state(provider)?;
    let previous_revision = previous.cursor.clone();
    let scanned_before = previous.last_full_at.is_some() || previous.last_diff_at.is_some();
    let mode = if scanned_before && previous_revision.as_deref() != Some(SCAN_REVISION) {
        SyncMode::Full
    } else {
        mode
    };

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
    // Albums are decided per folder (see `group_albums`), so the files of one
    // folder are read together: all of them when any one changed.
    files.sort_by(|a, b| (a.0.parent(), &a.0).cmp(&(b.0.parent(), &b.0)));
    let mut processed = 0usize;
    let mut start = 0usize;
    while start < files.len() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let dir = files[start].0.parent();
        let end = start
            + files[start..]
                .iter()
                .take_while(|f| f.0.parent() == dir)
                .count();
        let group = &files[start..end];
        start = end;
        let changed = mode == SyncMode::Full
            || group.iter().any(|(path, _, meta)| {
                known.get(path.to_string_lossy().as_ref()).is_none_or(|fp| {
                    fp.size != Some(meta.len()) || fp.mtime_ms != Some(mtime_ms(meta))
                })
            });
        let mut read: Vec<TrackInput> = Vec::with_capacity(group.len());
        for (path, lib, meta) in group {
            if cancel.load(Ordering::Relaxed) {
                // A half-read folder is not committed: its albums would be incomplete.
                report.cancelled = true;
                break;
            }
            let remote_id = path.to_string_lossy().into_owned();
            seen.insert(remote_id.clone());
            processed += 1;
            if processed.is_multiple_of(50) {
                progress(Progress {
                    phase: Phase::Reading,
                    files_found: files.len(),
                    files_processed: processed,
                });
            }
            if !changed {
                report.unchanged += 1;
                continue;
            }
            let facts = FileFacts {
                provider_id: provider,
                library_id: Some(*lib),
                remote_id: &remote_id,
                path,
                size: meta.len(),
                mtime_ms: mtime_ms(meta),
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
                Ok(t) => read.push(t),
                Err(e) => report.fail(path, e.to_string()),
            }
        }
        if report.cancelled {
            break;
        }
        group_albums(&mut read);
        for t in read {
            batch.push(t);
            if batch.len() >= BATCH {
                flush(&mut batch, &mut report)?;
            }
        }
        progress(Progress {
            phase: Phase::Reading,
            files_found: files.len(),
            files_processed: processed,
        });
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
            cursor: if report.cancelled {
                previous_revision
            } else {
                Some(SCAN_REVISION.to_owned())
            },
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
