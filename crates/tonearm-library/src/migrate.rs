//! Forward-only schema migrations keyed on `PRAGMA user_version`.
//!
//! Each migration runs in its own transaction together with the version bump,
//! so a crash leaves the database at a consistent version. Migrations are never
//! edited after release; new changes get a new file.

use crate::error::{LibraryError, Result};
use rusqlite::Connection;

/// Ordered migrations. Index + 1 is the resulting `user_version`.
pub const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_play_queue.sql"),
    include_str!("../migrations/0003_playlists.sql"),
    include_str!("../migrations/0004_album_art.sql"),
    include_str!("../migrations/0005_dsp.sql"),
    include_str!("../migrations/0006_track_ids.sql"),
];

/// The schema version this build writes.
pub fn latest_version() -> i64 {
    MIGRATIONS.len() as i64
}

pub fn current_version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

/// Applies pending migrations. Returns the number applied.
pub fn migrate(conn: &mut Connection) -> Result<usize> {
    let found = current_version(conn)?;
    let latest = latest_version();
    if found > latest {
        return Err(LibraryError::SchemaTooNew {
            found,
            supported: latest,
        });
    }
    let mut applied = 0;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
        let version = i as i64 + 1;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
        tracing::info!(version, "applied library migration");
        applied += 1;
    }
    Ok(applied)
}
