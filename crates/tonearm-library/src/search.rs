//! Full-text search over tracks, albums and artists (A02 §5).
//!
//! Every query token must match as a word prefix, case- and accent-insensitively
//! ("beyon" finds "Beyoncé"). Results are ranked by BM25, title weighted
//! highest, and limited to visible items.

use crate::db::Database;
use crate::error::Result;
use crate::sql::{ALBUM_COLS, TRACK_COLS, fts_query, map_album, map_track, track_filter};
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use tonearm_core::model::{Album, Artist, LibraryFilter, Track};
use tonearm_core::{ArtistId, ProviderId};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.albums.is_empty() && self.artists.is_empty()
    }
}

impl Database {
    pub fn search(
        &self,
        text: &str,
        filter: &LibraryFilter,
        limit_per_kind: u32,
    ) -> Result<SearchResults> {
        let Some(q) = fts_query(text) else {
            return Ok(SearchResults::default());
        };
        let limit = Value::Integer(limit_per_kind.clamp(1, 200).into());
        let mut fp = Vec::new();
        let wh = track_filter(filter, &mut fp);
        self.read_tx(|c| {
            let mut p = vec![Value::Text(q.clone())];
            p.extend(fp.iter().cloned());
            p.push(limit.clone());
            let mut s = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM fts_track f JOIN track t ON t.id = f.rowid LEFT JOIN album a ON a.id = t.album_id
                 WHERE fts_track MATCH ? AND {wh}
                 ORDER BY bm25(fts_track, 10.0, 4.0, 2.0), t.sort_key LIMIT ?"
            ))?;
            let tracks = s.query_map(params_from_iter(p), map_track)?.collect::<rusqlite::Result<Vec<_>>>()?;

            let mut p = vec![Value::Text(q.clone())];
            p.extend(fp.iter().cloned());
            p.push(limit.clone());
            let mut s = c.prepare_cached(&format!(
                "WITH hits AS MATERIALIZED (SELECT rowid AS id, bm25(fts_album, 10.0, 3.0) AS rank FROM fts_album
                               WHERE fts_album MATCH ?)
                 SELECT {ALBUM_COLS} FROM hits h JOIN album a ON a.id = h.id
                 JOIN track t ON t.album_id = a.id
                 WHERE {wh}
                 GROUP BY a.id ORDER BY MIN(h.rank), a.sort_key LIMIT ?"
            ))?;
            let albums = s.query_map(params_from_iter(p), map_album)?.collect::<rusqlite::Result<Vec<_>>>()?;

            let mut p = vec![Value::Text(q.clone())];
            p.extend(fp.iter().cloned());
            p.extend(fp.iter().cloned());
            p.push(limit.clone());
            // Parameter order follows the text: match, filter, filter, limit.
            let mut s = c.prepare_cached(&format!(
                "WITH hits AS MATERIALIZED (SELECT rowid AS id, bm25(fts_artist) AS rank FROM fts_artist WHERE fts_artist MATCH ?),
                 visible AS (
                    SELECT ta.artist_id, t.id AS track_id, t.album_id FROM track_artist ta
                      JOIN track t ON t.id = ta.track_id WHERE {wh}
                    UNION
                    SELECT aa.artist_id, t.id, t.album_id FROM album_artist aa
                      JOIN track t ON t.album_id = aa.album_id WHERE {wh})
                 SELECT ar.id, ar.provider_id, ar.name, COUNT(DISTINCT v.track_id), COUNT(DISTINCT v.album_id)
                 FROM hits h JOIN artist ar ON ar.id = h.id JOIN visible v ON v.artist_id = ar.id
                 GROUP BY ar.id ORDER BY MIN(h.rank), ar.sort_key LIMIT ?"
            ))?;
            let artists = s
                .query_map(params_from_iter(p), |r| {
                    Ok(Artist {
                        id: ArtistId(r.get(0)?),
                        provider_id: ProviderId(r.get(1)?),
                        name: r.get(2)?,
                        track_count: r.get(3)?,
                        album_count: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(SearchResults { tracks, albums, artists })
        })
    }
}
