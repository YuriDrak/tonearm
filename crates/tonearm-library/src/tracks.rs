//! Track upsert (with album / artist / genre resolution), lookup, deletion,
//! orphan pruning and per-provider sync state.

use crate::db::Database;
use crate::error::{LibraryError, Result};
use crate::sql::{TRACK_COLS, TRACK_FROM, map_track, now_ms, order_sql, track_filter};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use tonearm_core::model::{
    AlbumInput, ArtistRole, LibraryFilter, Page, SortOrder, Track, TrackInput, TrackSort,
};
use tonearm_core::text::{album_key, name_key, norm, sort_key};
use tonearm_core::{AlbumId, ArtistId, GenreId, ProviderId, TimestampMs, TrackId};

/// Result of an upsert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpsertOutcome {
    pub id: TrackId,
    pub inserted: bool,
}

/// What is known about a recording from another device (see
/// [`Database::find_equivalent`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct Equivalent<'a> {
    pub mbid: Option<&'a str>,
    pub isrc: Option<&'a str>,
    pub title: &'a str,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub duration_ms: Option<u64>,
}

/// Per-provider sync bookkeeping (A01 §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncState {
    pub last_full_at: Option<TimestampMs>,
    pub last_diff_at: Option<TimestampMs>,
    pub cursor: Option<String>,
    pub last_result: Option<String>,
    pub last_message: Option<String>,
}

fn upsert_artist(c: &Connection, provider: ProviderId, name: &str) -> Result<ArtistId> {
    let name = norm(name);
    let id: i64 = c.query_row(
        "INSERT INTO artist (provider_id, name, name_key, sort_key) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (provider_id, name_key) DO UPDATE SET name = excluded.name, sort_key = excluded.sort_key
         RETURNING id",
        params![provider.0, name, name_key(&name), sort_key(&name)],
        |r| r.get(0),
    )?;
    c.execute("DELETE FROM fts_artist WHERE rowid = ?1", [id])?;
    c.execute(
        "INSERT INTO fts_artist (rowid, name) VALUES (?1, ?2)",
        params![id, name],
    )?;
    Ok(ArtistId(id))
}

fn upsert_genre(c: &Connection, provider: ProviderId, name: &str) -> Result<GenreId> {
    let name = norm(name);
    let id: i64 = c.query_row(
        "INSERT INTO genre (provider_id, name, name_key, sort_key) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (provider_id, name_key) DO UPDATE SET name = excluded.name, sort_key = excluded.sort_key
         RETURNING id",
        params![provider.0, name, name_key(&name), sort_key(&name)],
        |r| r.get(0),
    )?;
    Ok(GenreId(id))
}

fn unique_names(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    names
        .into_iter()
        .map(|n| norm(&n))
        .filter(|n| !n.is_empty() && seen.insert(name_key(n)))
        .collect()
}

fn upsert_album(
    c: &Connection,
    provider: ProviderId,
    a: &AlbumInput,
    fallback_artists: &[String],
    now: TimestampMs,
) -> Result<AlbumId> {
    let artists = unique_names(if a.artists.is_empty() {
        fallback_artists.to_vec()
    } else {
        a.artists.clone()
    });
    // Server albums are identified by their ID; file albums by title + artists + discriminator.
    let key = match &a.remote_id {
        Some(rid) => format!("remote\u{1f}{rid}"),
        None => album_key(&a.title, &artists, a.discriminator.as_deref()),
    };
    let display = artists.join(", ");
    let title = norm(&a.title);
    let id: i64 = c.query_row(
        "INSERT INTO album (provider_id, album_key, remote_id, title, sort_key, artist_display, artist_sort,
                            year, compilation, mbid, date_added, art_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (provider_id, album_key) DO UPDATE SET
            title = excluded.title, sort_key = excluded.sort_key,
            artist_display = excluded.artist_display, artist_sort = excluded.artist_sort,
            year = COALESCE(excluded.year, album.year), compilation = excluded.compilation,
            mbid = COALESCE(excluded.mbid, album.mbid),
            art_ref = COALESCE(excluded.art_ref, album.art_ref)
         RETURNING id",
        params![
            provider.0,
            key,
            a.remote_id,
            title,
            sort_key(&title),
            display,
            sort_key(&display),
            a.year,
            a.compilation,
            a.mbid,
            now,
            a.art_ref
        ],
        |r| r.get(0),
    )?;
    c.execute("DELETE FROM album_artist WHERE album_id = ?1", [id])?;
    for (pos, name) in artists.iter().enumerate() {
        let aid = upsert_artist(c, provider, name)?;
        c.execute(
            "INSERT OR IGNORE INTO album_artist (album_id, artist_id, position) VALUES (?1, ?2, ?3)",
            params![id, aid.0, pos as i64],
        )?;
    }
    c.execute("DELETE FROM fts_album WHERE rowid = ?1", [id])?;
    c.execute(
        "INSERT INTO fts_album (rowid, title, artists) VALUES (?1, ?2, ?3)",
        params![id, title, display],
    )?;
    Ok(AlbumId(id))
}

/// Inserts or updates one track inside an open write transaction.
pub(crate) fn upsert_in(c: &Connection, t: &TrackInput, now: TimestampMs) -> Result<UpsertOutcome> {
    t.validate()?;
    let p = t.provider_id;
    let main_artists = unique_names(
        t.artists
            .iter()
            .filter(|a| a.role == ArtistRole::Artist)
            .map(|a| a.name.clone()),
    );
    let album_id = match &t.album {
        Some(a) => Some(upsert_album(c, p, a, &main_artists, now)?),
        None => None,
    };
    let artist_display = if main_artists.is_empty() {
        t.album
            .as_ref()
            .map(|a| unique_names(a.artists.clone()).join(", "))
            .unwrap_or_default()
    } else {
        main_artists.join(", ")
    };
    let title = norm(&t.title);
    let existed: bool = c
        .query_row(
            "SELECT 1 FROM track WHERE provider_id = ?1 AND remote_id = ?2",
            params![p.0, t.remote_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    let f = &t.format;
    let rg = &t.replay_gain;
    let id: i64 = c.query_row(
        "INSERT INTO track (provider_id, library_id, remote_id, title, sort_key, album_id, artist_display,
                            artist_sort, track_no, disc_no, duration_ms, year, path, size_bytes, mtime_ms,
                            container, codec, bitrate_kbps, sample_rate, bit_depth, channels,
                            rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak,
                            mbid, isrc, explicit, bpm, comment, date_added, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                 ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32)
         ON CONFLICT (provider_id, remote_id) DO UPDATE SET
            library_id = excluded.library_id, title = excluded.title, sort_key = excluded.sort_key,
            album_id = excluded.album_id, artist_display = excluded.artist_display,
            artist_sort = excluded.artist_sort, track_no = excluded.track_no, disc_no = excluded.disc_no,
            duration_ms = excluded.duration_ms, year = excluded.year, path = excluded.path,
            size_bytes = excluded.size_bytes, mtime_ms = excluded.mtime_ms, container = excluded.container,
            codec = excluded.codec, bitrate_kbps = excluded.bitrate_kbps, sample_rate = excluded.sample_rate,
            bit_depth = excluded.bit_depth, channels = excluded.channels,
            rg_track_gain = excluded.rg_track_gain, rg_track_peak = excluded.rg_track_peak,
            rg_album_gain = excluded.rg_album_gain, rg_album_peak = excluded.rg_album_peak,
            mbid = excluded.mbid, isrc = excluded.isrc, explicit = excluded.explicit, bpm = excluded.bpm,
            comment = excluded.comment, updated_at = excluded.updated_at
            -- date_added is deliberately kept: stable date added (A01 §3.2)
         RETURNING id",
        params![
            p.0,
            t.library_id.map(|l| l.0),
            t.remote_id,
            title,
            sort_key(&title),
            album_id.map(|a| a.0),
            artist_display,
            sort_key(&artist_display),
            t.track_no,
            t.disc_no,
            t.duration_ms.map(|d| d as i64),
            t.year,
            t.path,
            t.size_bytes.map(|s| s as i64),
            t.mtime_ms,
            f.container,
            f.codec,
            f.bitrate_kbps,
            f.sample_rate,
            f.bit_depth,
            f.channels,
            rg.track_gain_db,
            rg.track_peak,
            rg.album_gain_db,
            rg.album_peak,
            t.mbid,
            t.isrc,
            t.explicit,
            t.bpm.map(f64::from),
            t.comment,
            t.date_added.unwrap_or(now),
            now
        ],
        |r| r.get(0),
    )?;

    c.execute("DELETE FROM track_artist WHERE track_id = ?1", [id])?;
    let mut seen = std::collections::HashSet::new();
    for (pos, credit) in t.artists.iter().enumerate() {
        let name = norm(&credit.name);
        if name.is_empty() || !seen.insert((name_key(&name), credit.role)) {
            continue;
        }
        let aid = upsert_artist(c, p, &name)?;
        c.execute(
            "INSERT OR IGNORE INTO track_artist (track_id, artist_id, role, position) VALUES (?1, ?2, ?3, ?4)",
            params![id, aid.0, credit.role.as_str(), pos as i64],
        )?;
    }
    c.execute("DELETE FROM track_genre WHERE track_id = ?1", [id])?;
    for (pos, g) in unique_names(t.genres.clone()).iter().enumerate() {
        let gid = upsert_genre(c, p, g)?;
        c.execute(
            "INSERT OR IGNORE INTO track_genre (track_id, genre_id, position) VALUES (?1, ?2, ?3)",
            params![id, gid.0, pos as i64],
        )?;
    }
    let album_title = t.album.as_ref().map(|a| norm(&a.title)).unwrap_or_default();
    c.execute("DELETE FROM fts_track WHERE rowid = ?1", [id])?;
    c.execute(
        "INSERT INTO fts_track (rowid, title, artists, album) VALUES (?1, ?2, ?3, ?4)",
        params![id, title, artist_display, album_title],
    )?;
    Ok(UpsertOutcome {
        id: TrackId(id),
        inserted: !existed,
    })
}

impl Database {
    /// Inserts or updates one track. Metadata is replaced; user data and
    /// `date_added` are preserved.
    pub fn upsert_track(&self, t: &TrackInput) -> Result<UpsertOutcome> {
        let now = now_ms();
        self.write(|tx| upsert_in(tx, t, now))
    }

    /// Upserts a batch in one transaction (sync batches, A01 §5).
    pub fn upsert_tracks(&self, batch: &[TrackInput]) -> Result<Vec<UpsertOutcome>> {
        let now = now_ms();
        self.write(|tx| batch.iter().map(|t| upsert_in(tx, t, now)).collect())
    }

    pub fn get_track(&self, id: TrackId) -> Result<Track> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {TRACK_COLS} FROM {TRACK_FROM} WHERE t.id = ?1"),
                [id.0],
                map_track,
            )
            .optional()?
            .ok_or(LibraryError::NotFound {
                what: "track",
                id: id.0,
            })
        })
    }

    pub fn find_track(&self, provider: ProviderId, remote_id: &str) -> Result<Option<Track>> {
        self.read(|c| {
            Ok(c.query_row(
                &format!("SELECT {TRACK_COLS} FROM {TRACK_FROM} WHERE t.provider_id = ?1 AND t.remote_id = ?2"),
                params![provider.0, remote_id],
                map_track,
            )
            .optional()?)
        })
    }

    /// The same recording in another provider, for queue items whose own
    /// source is not configured here: by MusicBrainz recording ID, then ISRC,
    /// then title + artist with a duration within 3 s (album breaks ties).
    pub fn find_equivalent(&self, want: &Equivalent<'_>) -> Result<Option<Track>> {
        self.read(|c| {
            for (col, v) in [("t.mbid", want.mbid), ("t.isrc", want.isrc)] {
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    let t = c
                        .query_row(
                            &format!("SELECT {TRACK_COLS} FROM {TRACK_FROM} WHERE {col} = ?1 ORDER BY t.id LIMIT 1"),
                            [v],
                            map_track,
                        )
                        .optional()?;
                    if t.is_some() {
                        return Ok(t);
                    }
                }
            }
            let Some(artist) = want.artist.filter(|a| !a.is_empty()) else {
                return Ok(None);
            };
            if want.title.trim().is_empty() {
                return Ok(None);
            }
            let mut stmt = c.prepare(&format!(
                "SELECT {TRACK_COLS} FROM {TRACK_FROM} WHERE t.sort_key = ?1 ORDER BY t.id LIMIT 50"
            ))?;
            let rows = stmt
                .query_map([sort_key(want.title)], map_track)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let artist = name_key(artist);
            let close = |t: &Track| match (want.duration_ms, t.duration_ms) {
                (Some(a), Some(b)) => a.abs_diff(b) <= 3_000,
                _ => true,
            };
            let album = want.album.map(name_key);
            Ok(rows
                .into_iter()
                .filter(|t| name_key(&t.artist_display) == artist && close(t))
                .max_by_key(|t| t.album_title.as_deref().map(name_key) == album))
        })
    }

    /// A page of visible tracks.
    pub fn tracks(
        &self,
        filter: &LibraryFilter,
        sort: TrackSort,
        order: SortOrder,
        page: Page,
    ) -> Result<Vec<Track>> {
        let mut params = Vec::new();
        let wh = track_filter(filter, &mut params);
        let o = order_sql(order);
        let by = match sort {
            TrackSort::Title => format!("t.sort_key {o}"),
            TrackSort::Artist => {
                format!("t.artist_sort {o}, a.sort_key {o}, t.disc_no, t.track_no")
            }
            TrackSort::Album => format!("a.sort_key {o}, t.disc_no, t.track_no"),
            TrackSort::DateAdded => format!("t.date_added {o}"),
            TrackSort::Duration => format!("t.duration_ms {o}"),
        };
        params.push(Value::Integer(page.limit.into()));
        params.push(Value::Integer(page.offset.into()));
        self.read(|c| {
            let sql = format!(
                "SELECT {TRACK_COLS} FROM {TRACK_FROM} WHERE {wh} ORDER BY {by}, t.sort_key, t.id LIMIT ? OFFSET ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            let rows = s.query_map(params_from_iter(params), map_track)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Number of visible tracks.
    pub fn track_count(&self, filter: &LibraryFilter) -> Result<u64> {
        let mut params = Vec::new();
        let wh = track_filter(filter, &mut params);
        self.read(|c| {
            Ok(c.query_row(
                &format!("SELECT COUNT(*) FROM track t WHERE {wh}"),
                params_from_iter(params),
                |r| r.get::<_, i64>(0),
            )? as u64)
        })
    }

    /// Deletes a track by its provider identity. Returns whether it existed.
    pub fn delete_track(&self, provider: ProviderId, remote_id: &str) -> Result<bool> {
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM track WHERE provider_id = ?1 AND remote_id = ?2",
                params![provider.0, remote_id],
            )? > 0)
        })
    }

    /// Removes albums, artists and genres no longer referenced by any track
    /// (A01 §5.2 "remove empty albums/artists/genres"). Returns rows removed.
    pub fn prune_orphans(&self) -> Result<usize> {
        self.write(|tx| {
            let mut n = tx.execute("DELETE FROM album WHERE NOT EXISTS (SELECT 1 FROM track t WHERE t.album_id = album.id)", [])?;
            n += tx.execute(
                "DELETE FROM artist WHERE NOT EXISTS (SELECT 1 FROM track_artist ta WHERE ta.artist_id = artist.id)
                   AND NOT EXISTS (SELECT 1 FROM album_artist aa WHERE aa.artist_id = artist.id)",
                [],
            )?;
            n += tx.execute("DELETE FROM genre WHERE NOT EXISTS (SELECT 1 FROM track_genre tg WHERE tg.genre_id = genre.id)", [])?;
            Ok(n)
        })
    }

    pub fn sync_state(&self, provider: ProviderId) -> Result<SyncState> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT last_full_at, last_diff_at, cursor, last_result, last_message FROM sync_state WHERE provider_id = ?1",
                [provider.0],
                |r| {
                    Ok(SyncState {
                        last_full_at: r.get(0)?,
                        last_diff_at: r.get(1)?,
                        cursor: r.get(2)?,
                        last_result: r.get(3)?,
                        last_message: r.get(4)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
        })
    }

    pub fn set_sync_state(&self, provider: ProviderId, s: &SyncState) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO sync_state (provider_id, last_full_at, last_diff_at, cursor, last_result, last_message)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (provider_id) DO UPDATE SET last_full_at = excluded.last_full_at,
                    last_diff_at = excluded.last_diff_at, cursor = excluded.cursor,
                    last_result = excluded.last_result, last_message = excluded.last_message",
                params![provider.0, s.last_full_at, s.last_diff_at, s.cursor, s.last_result, s.last_message],
            )?;
            Ok(())
        })
    }
}

/// Size and modification time recorded for a file-provider track; together
/// they act as the tag cache key (A01 §3.1: unchanged files are not re-read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub size: Option<u64>,
    pub mtime_ms: Option<TimestampMs>,
}

impl Database {
    /// `remote_id → fingerprint` for every track of a provider.
    pub fn track_fingerprints(
        &self,
        provider: ProviderId,
    ) -> Result<std::collections::HashMap<String, Fingerprint>> {
        self.read(|c| {
            let mut s = c.prepare_cached(
                "SELECT remote_id, size_bytes, mtime_ms FROM track WHERE provider_id = ?1",
            )?;
            let rows = s.query_map([provider.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    Fingerprint {
                        size: r.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                        mtime_ms: r.get(2)?,
                    },
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Deletes tracks by remote ID in one transaction. Returns how many existed.
    pub fn delete_tracks(&self, provider: ProviderId, remote_ids: &[String]) -> Result<usize> {
        self.write(|tx| {
            let mut s =
                tx.prepare_cached("DELETE FROM track WHERE provider_id = ?1 AND remote_id = ?2")?;
            let mut n = 0;
            for rid in remote_ids {
                n += s.execute(params![provider.0, rid])?;
            }
            Ok(n)
        })
    }

    /// "Clear tag cache" (A01 §3.1): forgets fingerprints so the next sync re-reads every file.
    pub fn clear_fingerprints(&self, provider: ProviderId) -> Result<usize> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE track SET mtime_ms = NULL WHERE provider_id = ?1",
                [provider.0],
            )?)
        })
    }
}
