//! Per-track user data and play history (A09 §F9.1–F9.2).

use crate::db::Database;
use crate::error::{LibraryError, Result};
use rusqlite::{OptionalExtension, params};
use tonearm_core::model::{PlayOutcome, TrackUser};
use tonearm_core::{CoreError, TimestampMs, TrackId};

fn ensure_track(tx: &rusqlite::Connection, id: TrackId) -> Result<()> {
    let exists = tx
        .query_row("SELECT 1 FROM track WHERE id = ?1", [id.0], |_| Ok(()))
        .optional()?
        .is_some();
    if exists {
        Ok(())
    } else {
        Err(LibraryError::NotFound {
            what: "track",
            id: id.0,
        })
    }
}

fn ensure_row(tx: &rusqlite::Connection, id: TrackId) -> Result<()> {
    ensure_track(tx, id)?;
    tx.execute(
        "INSERT OR IGNORE INTO track_user (track_id) VALUES (?1)",
        [id.0],
    )?;
    Ok(())
}

impl Database {
    /// User data for a track (defaults when nothing was recorded yet).
    pub fn track_user(&self, id: TrackId) -> Result<TrackUser> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT rating, favourite, favourite_at, play_count, skip_count, last_played, last_skipped, resume_ms
                 FROM track_user WHERE track_id = ?1",
                [id.0],
                |r| {
                    Ok(TrackUser {
                        rating: r.get(0)?,
                        favourite: r.get(1)?,
                        favourite_at: r.get(2)?,
                        play_count: r.get(3)?,
                        skip_count: r.get(4)?,
                        last_played: r.get(5)?,
                        last_skipped: r.get(6)?,
                        resume_ms: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u64),
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
        })
    }

    /// Rating 0–10 (half stars) or `None` to clear.
    pub fn set_rating(&self, id: TrackId, rating: Option<u8>) -> Result<()> {
        if rating.is_some_and(|r| r > 10) {
            return Err(CoreError::invalid("rating", "must be 0..=10").into());
        }
        self.write(|tx| {
            ensure_row(tx, id)?;
            tx.execute(
                "UPDATE track_user SET rating = ?2 WHERE track_id = ?1",
                params![id.0, rating],
            )?;
            Ok(())
        })
    }

    pub fn set_favourite(&self, id: TrackId, favourite: bool, at: TimestampMs) -> Result<()> {
        self.write(|tx| {
            ensure_row(tx, id)?;
            tx.execute(
                "UPDATE track_user SET favourite = ?2, favourite_at = CASE WHEN ?2 THEN ?3 ELSE NULL END WHERE track_id = ?1",
                params![id.0, favourite, at],
            )?;
            Ok(())
        })
    }

    pub fn set_resume_point(&self, id: TrackId, resume_ms: Option<u64>) -> Result<()> {
        self.write(|tx| {
            ensure_row(tx, id)?;
            tx.execute(
                "UPDATE track_user SET resume_ms = ?2 WHERE track_id = ?1",
                params![id.0, resume_ms.map(|v| v as i64)],
            )?;
            Ok(())
        })
    }

    /// Appends a history event and updates the counters in the same transaction.
    /// Threshold decisions (played vs skipped) are made by the caller using the
    /// history settings (A09 §F9.1).
    pub fn record_play(
        &self,
        id: TrackId,
        outcome: PlayOutcome,
        at: TimestampMs,
        listened_ms: u64,
    ) -> Result<()> {
        self.write(|tx| {
            ensure_row(tx, id)?;
            let o = match outcome {
                PlayOutcome::Played => "played",
                PlayOutcome::Skipped => "skipped",
            };
            tx.execute(
                "INSERT INTO play_event (track_id, at, outcome, listened_ms) VALUES (?1, ?2, ?3, ?4)",
                params![id.0, at, o, listened_ms as i64],
            )?;
            match outcome {
                PlayOutcome::Played => tx.execute(
                    "UPDATE track_user SET play_count = play_count + 1,
                        last_played = MAX(COALESCE(last_played, 0), ?2) WHERE track_id = ?1",
                    params![id.0, at],
                )?,
                PlayOutcome::Skipped => tx.execute(
                    "UPDATE track_user SET skip_count = skip_count + 1,
                        last_skipped = MAX(COALESCE(last_skipped, 0), ?2) WHERE track_id = ?1",
                    params![id.0, at],
                )?,
            };
            Ok(())
        })
    }

    /// History events for a track, newest first.
    pub fn play_events(
        &self,
        id: TrackId,
        limit: u32,
    ) -> Result<Vec<(TimestampMs, PlayOutcome, u64)>> {
        self.read(|c| {
            let mut s = c.prepare_cached(
                "SELECT at, outcome, listened_ms FROM play_event WHERE track_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2",
            )?;
            let rows = s.query_map(params![id.0, limit], |r| {
                let o: String = r.get(1)?;
                Ok((
                    r.get(0)?,
                    if o == "played" { PlayOutcome::Played } else { PlayOutcome::Skipped },
                    r.get::<_, i64>(2)? as u64,
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }
}
