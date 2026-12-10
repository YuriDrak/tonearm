//! Sync bookkeeping shared by every provider: report, progress, and the
//! [`Ingest`] helper that batches upserts, detects unchanged items and removes
//! what disappeared from the server (only after a complete listing).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tonearm_core::model::TrackInput;
use tonearm_core::{ProviderId, settings};
use tonearm_library::{Database, Fingerprint, LibraryError, SyncState};

/// Commit size: large enough to amortise transactions, small enough that a
/// killed process loses little work.
pub const BATCH: usize = 200;
/// Per-item errors kept in a report (the count is always exact).
pub const MAX_REPORTED_ERRORS: usize = 50;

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
    pub(crate) fn fail(&mut self, path: &Path, reason: String) {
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

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Feeds tracks from a provider listing into the library.
pub struct Ingest<'a> {
    db: &'a Database,
    provider: ProviderId,
    mode: SyncMode,
    known: HashMap<String, Fingerprint>,
    seen: HashSet<String>,
    batch: Vec<TrackInput>,
    report: SyncReport,
}

impl std::fmt::Debug for Ingest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ingest")
            .field("provider", &self.provider)
            .field("report", &self.report)
            .finish()
    }
}

impl<'a> Ingest<'a> {
    pub fn new(
        db: &'a Database,
        provider: ProviderId,
        mode: SyncMode,
    ) -> Result<Self, LibraryError> {
        Ok(Ingest {
            db,
            provider,
            mode,
            known: db.track_fingerprints(provider)?,
            seen: HashSet::new(),
            batch: Vec::with_capacity(BATCH),
            report: SyncReport::default(),
        })
    }

    pub fn report(&self) -> &SyncReport {
        &self.report
    }

    pub fn report_mut(&mut self) -> &mut SyncReport {
        &mut self.report
    }

    /// Records `remote_id` as present. Returns true (and counts it unchanged)
    /// on a differential sync when size and modification time match.
    pub fn unchanged(&mut self, remote_id: &str, size: Option<u64>, mtime_ms: Option<i64>) -> bool {
        self.report.files_found += 1;
        self.seen.insert(remote_id.to_owned());
        let same = self.mode == SyncMode::Differential
            && (size.is_some() || mtime_ms.is_some())
            && self
                .known
                .get(remote_id)
                .is_some_and(|fp| fp.size == size && fp.mtime_ms == mtime_ms);
        if same {
            self.report.unchanged += 1;
        }
        same
    }

    /// Adds or updates a track. Call [`Ingest::unchanged`] first for it.
    pub fn push(&mut self, t: TrackInput) -> Result<(), LibraryError> {
        self.seen.insert(t.remote_id.clone());
        self.batch.push(t);
        if self.batch.len() >= BATCH {
            self.flush()?;
        }
        Ok(())
    }

    /// Lists an item and adds it, without change detection (API servers).
    pub fn add(&mut self, t: TrackInput) -> Result<(), LibraryError> {
        self.report.files_found += 1;
        self.push(t)
    }

    pub fn fail(&mut self, id: &str, reason: impl Into<String>) {
        self.report.fail(Path::new(id), reason.into());
    }

    fn flush(&mut self) -> Result<(), LibraryError> {
        if self.batch.is_empty() {
            return Ok(());
        }
        for o in self.db.upsert_tracks(&self.batch)? {
            if o.inserted {
                self.report.added += 1;
            } else {
                self.report.updated += 1;
            }
        }
        self.batch.clear();
        Ok(())
    }

    /// Commits the rest. With `complete` (the whole library was listed and not
    /// cancelled) tracks that were not seen are removed. Records sync state.
    pub fn finish(mut self, complete: bool, cancelled: bool) -> Result<SyncReport, LibraryError> {
        self.flush()?;
        self.report.cancelled = cancelled;
        if complete && !cancelled {
            let gone: Vec<String> = self
                .known
                .keys()
                .filter(|k| !self.seen.contains(*k))
                .cloned()
                .collect();
            self.report.removed = self.db.delete_tracks(self.provider, &gone)?;
            if self.db.setting(&settings::PRUNE_EMPTY_AFTER_SYNC)? {
                self.report.pruned = self.db.prune_orphans()?;
            }
        } else if !cancelled {
            self.report
                .unavailable_roots
                .push(PathBuf::from("(incomplete listing)"));
        }
        let mut state = self.db.sync_state(self.provider)?;
        if !cancelled {
            match self.mode {
                SyncMode::Full => state.last_full_at = Some(now_ms()),
                SyncMode::Differential => state.last_diff_at = Some(now_ms()),
            }
        }
        state.last_result = Some(self.report.result().to_owned());
        state.last_message = Some(self.report.summary());
        self.db.set_sync_state(
            self.provider,
            &SyncState {
                cursor: None,
                ..state
            },
        )?;
        tracing::info!(provider = %self.provider, result = self.report.result(), "{}", self.report.summary());
        Ok(self.report)
    }
}

/// ISO 8601 (`2024-05-01T10:20:30.123Z`) to ms since the epoch (UTC only; other offsets approximated).
pub fn iso8601_ms(t: &str) -> Option<i64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates() {
        assert_eq!(iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            iso8601_ms("2024-02-29T12:00:00.500Z"),
            Some(1_709_208_000_500)
        );
        assert_eq!(
            iso8601_ms("2024-02-29T12:00:00.5000000Z"),
            Some(1_709_208_000_500)
        );
        assert_eq!(iso8601_ms("nope"), None);
    }
}
