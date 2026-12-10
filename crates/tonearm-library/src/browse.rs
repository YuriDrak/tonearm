//! Browsing: albums, artists, genres and album detail (A02 §2).

use crate::db::Database;
use crate::error::{LibraryError, Result};
use crate::sql::{
    ALBUM_COLS, TRACK_COLS, TRACK_FROM, map_album, map_track, order_sql, track_filter,
};
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, params_from_iter};
use tonearm_core::model::{Album, AlbumSort, Artist, Genre, LibraryFilter, Page, SortOrder, Track};
use tonearm_core::{AlbumId, ArtistId, GenreId, ProviderId};

/// An album with its visible tracks in disc/track order.
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumDetail {
    pub album: Album,
    pub tracks: Vec<Track>,
}

impl Database {
    /// Albums that have at least one visible track.
    pub fn albums(
        &self,
        filter: &LibraryFilter,
        sort: AlbumSort,
        order: SortOrder,
        page: Page,
    ) -> Result<Vec<Album>> {
        let mut params = Vec::new();
        let wh = track_filter(filter, &mut params);
        let o = order_sql(order);
        let by = match sort {
            AlbumSort::Title => format!("a.sort_key {o}"),
            AlbumSort::Artist => format!("a.artist_sort {o}, a.year, a.sort_key"),
            // Albums without a year go last in both directions.
            AlbumSort::Year => format!("a.year IS NULL, a.year {o}"),
            AlbumSort::DateAdded => format!("a.date_added {o}"),
        };
        params.push(Value::Integer(page.limit.into()));
        params.push(Value::Integer(page.offset.into()));
        self.read(|c| {
            let sql = format!(
                "SELECT {ALBUM_COLS} FROM album a JOIN track t ON t.album_id = a.id WHERE {wh}
                 GROUP BY a.id ORDER BY {by}, a.sort_key, a.id LIMIT ? OFFSET ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            Ok(s.query_map(params_from_iter(params), map_album)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn album(&self, id: AlbumId) -> Result<AlbumDetail> {
        let filter = LibraryFilter::default();
        self.read_tx(|c| {
            let mut params = vec![Value::Integer(id.0)];
            let wh = track_filter(&filter, &mut params);
            let album = c
                .query_row(
                    &format!("SELECT {ALBUM_COLS} FROM album a JOIN track t ON t.album_id = a.id WHERE a.id = ? AND {wh} GROUP BY a.id"),
                    params_from_iter(params.clone()),
                    map_album,
                )
                .optional()?
                .ok_or(LibraryError::NotFound { what: "album", id: id.0 })?;
            let mut s = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM {TRACK_FROM} WHERE t.album_id = ? AND {wh}
                 ORDER BY COALESCE(t.disc_no, 1), t.track_no IS NULL, t.track_no, t.sort_key, t.id"
            ))?;
            let tracks = s.query_map(params_from_iter(params), map_track)?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(AlbumDetail { album, tracks })
        })
    }

    /// Artists credited (role `artist`) on visible tracks, or as album artists.
    pub fn artists(
        &self,
        filter: &LibraryFilter,
        order: SortOrder,
        page: Page,
    ) -> Result<Vec<Artist>> {
        let mut params = Vec::new();
        let wh = track_filter(filter, &mut params);
        let o = order_sql(order);
        params.push(Value::Integer(page.limit.into()));
        params.push(Value::Integer(page.offset.into()));
        self.read(|c| {
            let sql = format!(
                "WITH credited AS (
                    SELECT ta.artist_id, t.id AS track_id, t.album_id FROM track_artist ta
                      JOIN track t ON t.id = ta.track_id WHERE ta.role = 'artist' AND {wh}
                    UNION
                    SELECT aa.artist_id, t.id, t.album_id FROM album_artist aa
                      JOIN track t ON t.album_id = aa.album_id WHERE {wh})
                 SELECT ar.id, ar.provider_id, ar.name, COUNT(DISTINCT cr.track_id), COUNT(DISTINCT cr.album_id)
                 FROM artist ar JOIN credited cr ON cr.artist_id = ar.id
                 GROUP BY ar.id ORDER BY ar.sort_key {o}, ar.id LIMIT ? OFFSET ?"
            );
            // The filter appears twice in the CTE, so its parameters are needed twice.
            let n = params.len() - 2;
            let mut all: Vec<Value> = params[..n].to_vec();
            all.extend_from_slice(&params[..n]);
            all.extend_from_slice(&params[n..]);
            let mut s = c.prepare_cached(&sql)?;
            let rows = s.query_map(params_from_iter(all), |r| {
                Ok(Artist {
                    id: ArtistId(r.get(0)?),
                    provider_id: ProviderId(r.get(1)?),
                    name: r.get(2)?,
                    track_count: r.get(3)?,
                    album_count: r.get(4)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn genres(&self, filter: &LibraryFilter, page: Page) -> Result<Vec<Genre>> {
        let mut params = Vec::new();
        let wh = track_filter(filter, &mut params);
        params.push(Value::Integer(page.limit.into()));
        params.push(Value::Integer(page.offset.into()));
        self.read(|c| {
            let sql = format!(
                "SELECT g.id, g.provider_id, g.name, COUNT(t.id) FROM genre g
                 JOIN track_genre tg ON tg.genre_id = g.id JOIN track t ON t.id = tg.track_id
                 WHERE {wh} GROUP BY g.id ORDER BY g.sort_key, g.id LIMIT ? OFFSET ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            let rows = s.query_map(params_from_iter(params), |r| {
                Ok(Genre {
                    id: GenreId(r.get(0)?),
                    provider_id: ProviderId(r.get(1)?),
                    name: r.get(2)?,
                    track_count: r.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// One artist with counts over visible tracks, or `None` if it has none.
    pub fn artist(&self, id: ArtistId) -> Result<Option<Artist>> {
        let mut params = vec![Value::Integer(id.0)];
        let wh = track_filter(&LibraryFilter::default(), &mut params);
        self.read(|c| {
            let sql = format!(
                "SELECT ar.id, ar.provider_id, ar.name, COUNT(DISTINCT t.id), COUNT(DISTINCT t.album_id)
                 FROM artist ar JOIN track_artist ta ON ta.artist_id = ar.id JOIN track t ON t.id = ta.track_id
                 WHERE ar.id = ? AND {wh} GROUP BY ar.id"
            );
            Ok(c.query_row(&sql, params_from_iter(params), |r| {
                Ok(Artist {
                    id: ArtistId(r.get(0)?),
                    provider_id: ProviderId(r.get(1)?),
                    name: r.get(2)?,
                    track_count: r.get(3)?,
                    album_count: r.get(4)?,
                })
            })
            .optional()?)
        })
    }

    /// Number of albums with at least one visible track.
    pub fn album_count(&self, filter: &LibraryFilter) -> Result<u64> {
        let mut params = Vec::new();
        let wh = track_filter(filter, &mut params);
        self.read(|c| {
            Ok(c.query_row(
                &format!("SELECT COUNT(DISTINCT t.album_id) FROM track t WHERE t.album_id IS NOT NULL AND {wh}"),
                params_from_iter(params),
                |r| r.get::<_, i64>(0),
            )? as u64)
        })
    }

    /// Visible tracks of a genre, by artist, album and track number.
    pub fn genre_tracks(&self, genre: GenreId, page: Page) -> Result<Vec<Track>> {
        let mut params = vec![Value::Integer(genre.0)];
        let wh = track_filter(&LibraryFilter::default(), &mut params);
        params.push(Value::Integer(page.limit.into()));
        params.push(Value::Integer(page.offset.into()));
        self.read(|c| {
            let sql = format!(
                "SELECT {TRACK_COLS} FROM {TRACK_FROM}
                 WHERE t.id IN (SELECT track_id FROM track_genre WHERE genre_id = ?) AND {wh}
                 ORDER BY a.artist_sort, a.sort_key, COALESCE(t.disc_no, 1), t.track_no, t.id
                 LIMIT ? OFFSET ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            Ok(s.query_map(params_from_iter(params), map_track)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Albums with at least one visible track credited to the artist, oldest first.
    pub fn artist_albums(&self, artist: ArtistId) -> Result<Vec<Album>> {
        let mut params = vec![Value::Integer(artist.0)];
        let wh = track_filter(&LibraryFilter::default(), &mut params);
        self.read(|c| {
            let sql = format!(
                "SELECT {ALBUM_COLS} FROM album a JOIN track t ON t.album_id = a.id
                 WHERE a.id IN (SELECT t2.album_id FROM track t2 JOIN track_artist ta ON ta.track_id = t2.id
                                WHERE ta.artist_id = ? AND t2.album_id IS NOT NULL) AND {wh}
                 GROUP BY a.id ORDER BY a.year IS NULL, a.year, a.sort_key, a.id"
            );
            let mut s = c.prepare_cached(&sql)?;
            Ok(s.query_map(params_from_iter(params), map_album)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Albums by the last time one of their tracks was played, newest first.
    pub fn recently_played_albums(&self, limit: u32) -> Result<Vec<Album>> {
        let mut params = Vec::new();
        let wh = track_filter(&LibraryFilter::default(), &mut params);
        params.push(Value::Integer(limit.min(Page::MAX_LIMIT).into()));
        self.read(|c| {
            let sql = format!(
                "SELECT {ALBUM_COLS} FROM album a JOIN track t ON t.album_id = a.id
                 LEFT JOIN track_user u ON u.track_id = t.id WHERE {wh}
                 GROUP BY a.id HAVING MAX(u.last_played) IS NOT NULL
                 ORDER BY MAX(u.last_played) DESC, a.id LIMIT ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            Ok(s.query_map(params_from_iter(params), map_album)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Most played visible tracks (at least one play), most first.
    pub fn most_played_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        let mut params = Vec::new();
        let wh = track_filter(&LibraryFilter::default(), &mut params);
        params.push(Value::Integer(limit.min(Page::MAX_LIMIT).into()));
        self.read(|c| {
            let sql = format!(
                "SELECT {TRACK_COLS} FROM {TRACK_FROM} JOIN track_user u ON u.track_id = t.id
                 WHERE u.play_count > 0 AND {wh}
                 ORDER BY u.play_count DESC, u.last_played DESC, t.id LIMIT ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            Ok(s.query_map(params_from_iter(params), map_track)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Visible tracks credited to an artist (any role), by album then track number.
    pub fn artist_tracks(&self, artist: ArtistId, page: Page) -> Result<Vec<Track>> {
        let mut params = vec![Value::Integer(artist.0)];
        let wh = track_filter(&LibraryFilter::default(), &mut params);
        params.push(Value::Integer(page.limit.into()));
        params.push(Value::Integer(page.offset.into()));
        self.read(|c| {
            let sql = format!(
                "SELECT {TRACK_COLS} FROM {TRACK_FROM}
                 WHERE t.id IN (SELECT track_id FROM track_artist WHERE artist_id = ?) AND {wh}
                 ORDER BY a.year IS NULL, a.year, a.sort_key, COALESCE(t.disc_no, 1), t.track_no, t.id
                 LIMIT ? OFFSET ?"
            );
            let mut s = c.prepare_cached(&sql)?;
            Ok(s.query_map(params_from_iter(params), map_track)?.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }
}

/// What is needed to find an album's artwork.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumArtInfo {
    pub provider: tonearm_core::ProviderId,
    /// Provider reference (Subsonic coverArt id, Jellyfin item id).
    pub art_ref: Option<String>,
    /// Paths of the album's files, in album order.
    pub track_paths: Vec<String>,
}

impl Database {
    pub fn album_art_info(&self, id: AlbumId) -> Result<AlbumArtInfo> {
        self.read(|c| {
            let (provider, art_ref) = c.query_row(
                "SELECT provider_id, art_ref FROM album WHERE id = ?1",
                [id.0],
                |r| Ok((tonearm_core::ProviderId(r.get(0)?), r.get(1)?)),
            )?;
            let mut stmt = c.prepare(
                "SELECT path FROM track WHERE album_id = ?1 AND path IS NOT NULL
                 ORDER BY disc_no, track_no, path",
            )?;
            let track_paths = stmt
                .query_map([id.0], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(AlbumArtInfo {
                provider,
                art_ref,
                track_paths,
            })
        })
    }

    /// The album of a track.
    pub fn track_album(&self, id: tonearm_core::TrackId) -> Result<Option<AlbumId>> {
        self.read(|c| {
            Ok(
                c.query_row("SELECT album_id FROM track WHERE id = ?1", [id.0], |r| {
                    r.get::<_, Option<i64>>(0)
                })?
                .map(AlbumId),
            )
        })
    }
}
