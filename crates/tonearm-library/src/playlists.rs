//! User playlists (A04 §F4.1–F4.3): ordered entries that reference library
//! tracks, or keep a path and title when no track matches.

use crate::db::Database;
use crate::error::{LibraryError, Result};
use rusqlite::{OptionalExtension, params};
use tonearm_core::model::Track;
use tonearm_core::{TimestampMs, TrackId};

#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub comment: Option<String>,
    pub entries: u32,
    /// Sum of known entry durations.
    pub duration_ms: u64,
    pub created_at: TimestampMs,
    pub updated_at: TimestampMs,
}

/// One entry as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistEntry {
    pub position: u32,
    /// The library track, when the entry references one that still exists.
    pub track: Option<Track>,
    pub path: Option<String>,
    pub title: Option<String>,
    pub duration_ms: Option<u64>,
}

impl PlaylistEntry {
    pub fn display_title(&self) -> String {
        self.track
            .as_ref()
            .map(|t| t.title.clone())
            .or_else(|| self.title.clone())
            .or_else(|| {
                self.path.as_deref().map(|p| {
                    std::path::Path::new(p)
                        .file_stem()
                        .map_or(p.to_owned(), |s| s.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_default()
    }
}

/// `(ord, track_id, path, title, duration_ms)` as read from the table.
type RawEntry = (
    u32,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<i64>,
);

/// An entry to add.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EntryInput {
    pub track: Option<TrackId>,
    pub path: Option<String>,
    pub title: Option<String>,
    pub duration_ms: Option<u64>,
}

impl From<TrackId> for EntryInput {
    fn from(t: TrackId) -> Self {
        EntryInput {
            track: Some(t),
            ..Default::default()
        }
    }
}

fn touch(tx: &rusqlite::Connection, id: i64, now: TimestampMs) -> Result<()> {
    let n = tx.execute(
        "UPDATE playlist SET updated_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    if n == 0 {
        return Err(LibraryError::NotFound {
            what: "playlist",
            id,
        });
    }
    Ok(())
}

fn insert_entries(
    tx: &rusqlite::Connection,
    id: i64,
    first: u32,
    entries: &[EntryInput],
) -> Result<()> {
    let mut ins = tx.prepare_cached(
        "INSERT INTO playlist_entry (playlist_id, ord, track_id, path, title, duration_ms)
         VALUES (?1, ?2, (SELECT id FROM track WHERE id = ?3), ?4, ?5, ?6)",
    )?;
    for (i, e) in entries.iter().enumerate() {
        ins.execute(params![
            id,
            i64::from(first) + i as i64,
            e.track.map(|t| t.0),
            e.path,
            e.title,
            e.duration_ms.map(|d| d as i64),
        ])?;
    }
    Ok(())
}

/// Rewrites the order column as 0..n after a removal or move.
fn renumber(tx: &rusqlite::Connection, id: i64, order: &[i64]) -> Result<()> {
    // Two passes through negative values avoid primary-key collisions.
    let mut up = tx
        .prepare_cached("UPDATE playlist_entry SET ord = ?3 WHERE playlist_id = ?1 AND ord = ?2")?;
    for (new, old) in order.iter().enumerate() {
        up.execute(params![id, old, -(new as i64) - 1])?;
    }
    tx.execute(
        "UPDATE playlist_entry SET ord = -ord - 1 WHERE playlist_id = ?1 AND ord < 0",
        [id],
    )?;
    Ok(())
}

impl Database {
    pub fn create_playlist(&self, name: &str, now: TimestampMs) -> Result<i64> {
        let name = name.trim();
        if name.is_empty() {
            return Err(LibraryError::Invalid("playlist name is empty".into()));
        }
        self.write(|tx| {
            tx.execute(
                "INSERT INTO playlist (name, created_at, updated_at) VALUES (?1, ?2, ?2)",
                params![name, now],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    pub fn rename_playlist(&self, id: i64, name: &str, now: TimestampMs) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(LibraryError::Invalid("playlist name is empty".into()));
        }
        self.write(|tx| {
            touch(tx, id, now)?;
            tx.execute(
                "UPDATE playlist SET name = ?2 WHERE id = ?1",
                params![id, name],
            )?;
            Ok(())
        })
    }

    pub fn delete_playlist(&self, id: i64) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM playlist WHERE id = ?1", [id])? > 0))
    }

    /// All playlists, by name.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        self.read(|c| {
            let mut s = c.prepare_cached(
                "SELECT p.id, p.name, p.comment, p.created_at, p.updated_at,
                        COUNT(e.ord),
                        COALESCE(SUM(COALESCE(t.duration_ms, e.duration_ms)), 0)
                 FROM playlist p
                 LEFT JOIN playlist_entry e ON e.playlist_id = p.id
                 LEFT JOIN track t ON t.id = e.track_id
                 GROUP BY p.id ORDER BY p.name COLLATE NOCASE, p.id",
            )?;
            let rows = s.query_map([], |r| {
                Ok(Playlist {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    comment: r.get(2)?,
                    created_at: r.get(3)?,
                    updated_at: r.get(4)?,
                    entries: r.get::<_, i64>(5)? as u32,
                    duration_ms: r.get::<_, i64>(6)? as u64,
                })
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn playlist(&self, id: i64) -> Result<Playlist> {
        self.playlists()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or(LibraryError::NotFound {
                what: "playlist",
                id,
            })
    }

    /// Entries in order, with their library tracks.
    pub fn playlist_entries(&self, id: i64) -> Result<Vec<PlaylistEntry>> {
        let raw: Vec<RawEntry> = self.read_tx(|c| {
            c.query_row("SELECT 1 FROM playlist WHERE id = ?1", [id], |_| Ok(()))
                .optional()?
                .ok_or(LibraryError::NotFound {
                    what: "playlist",
                    id,
                })?;
            let mut s = c.prepare_cached(
                "SELECT ord, track_id, path, title, duration_ms FROM playlist_entry
                     WHERE playlist_id = ?1 ORDER BY ord",
            )?;
            let rows = s.query_map([id], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u32,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                ))
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        })?;
        raw.into_iter()
            .map(|(position, track, path, title, dur)| {
                let track = match track {
                    Some(t) => self.get_track(TrackId(t)).ok(),
                    None => None,
                };
                Ok(PlaylistEntry {
                    position,
                    track,
                    path,
                    title,
                    duration_ms: dur.map(|d| d as u64),
                })
            })
            .collect()
    }

    /// Replaces all entries.
    pub fn set_playlist_entries(
        &self,
        id: i64,
        entries: &[EntryInput],
        now: TimestampMs,
    ) -> Result<()> {
        self.write(|tx| {
            touch(tx, id, now)?;
            tx.execute("DELETE FROM playlist_entry WHERE playlist_id = ?1", [id])?;
            insert_entries(tx, id, 0, entries)
        })
    }

    /// Appends entries at the end.
    pub fn append_to_playlist(
        &self,
        id: i64,
        entries: &[EntryInput],
        now: TimestampMs,
    ) -> Result<()> {
        self.write(|tx| {
            touch(tx, id, now)?;
            let next: i64 = tx.query_row(
                "SELECT COALESCE(MAX(ord) + 1, 0) FROM playlist_entry WHERE playlist_id = ?1",
                [id],
                |r| r.get(0),
            )?;
            insert_entries(tx, id, next as u32, entries)
        })
    }

    /// Removes the entries at `positions`.
    pub fn remove_from_playlist(&self, id: i64, positions: &[u32], now: TimestampMs) -> Result<()> {
        self.write(|tx| {
            touch(tx, id, now)?;
            let mut del = tx
                .prepare_cached("DELETE FROM playlist_entry WHERE playlist_id = ?1 AND ord = ?2")?;
            for p in positions {
                del.execute(params![id, i64::from(*p)])?;
            }
            let order: Vec<i64> = {
                let mut s = tx.prepare_cached(
                    "SELECT ord FROM playlist_entry WHERE playlist_id = ?1 ORDER BY ord",
                )?;
                s.query_map([id], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?
            };
            renumber(tx, id, &order)
        })
    }

    /// Moves the entry at `from` to position `to`.
    pub fn move_in_playlist(&self, id: i64, from: u32, to: u32, now: TimestampMs) -> Result<()> {
        self.write(|tx| {
            touch(tx, id, now)?;
            let mut order: Vec<i64> = {
                let mut s = tx.prepare_cached(
                    "SELECT ord FROM playlist_entry WHERE playlist_id = ?1 ORDER BY ord",
                )?;
                s.query_map([id], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?
            };
            let from = from as usize;
            if from >= order.len() {
                return Err(LibraryError::Invalid("no entry at that position".into()));
            }
            let v = order.remove(from);
            order.insert((to as usize).min(order.len()), v);
            renumber(tx, id, &order)
        })
    }
}
