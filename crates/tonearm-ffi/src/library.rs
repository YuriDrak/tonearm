//! Library browsing for the Android screens: sorted lists, genres,
//! playlists, artist and album pages, grouped search and the Home rows.

use crate::{Core, CoreError, TrackItem, all_pages, failed, track_item};
use tonearm_core::model::{Album, AlbumSort, LibraryFilter, Page, SortOrder, TrackSort};
use tonearm_core::{AlbumId, ArtistId, GenreId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AlbumOrder {
    Title,
    Artist,
    Year,
    Recent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TrackOrder {
    Title,
    Artist,
    Album,
    Recent,
    Duration,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GenreItem {
    pub id: i64,
    pub name: String,
    pub track_count: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaylistItem {
    pub id: i64,
    pub name: String,
    pub entries: u32,
    pub duration_ms: u64,
}

/// A playlist page: its library tracks, and how many entries could not be
/// matched to the library (files elsewhere, removed tracks).
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaylistPage {
    pub playlist: PlaylistItem,
    pub tracks: Vec<TrackItem>,
    pub unmatched: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AlbumPage {
    pub album: crate::AlbumItem,
    pub tracks: Vec<TrackItem>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ArtistPage {
    pub artist: crate::ArtistItem,
    pub albums: Vec<crate::AlbumItem>,
    pub tracks: Vec<TrackItem>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SearchGroups {
    pub artists: Vec<crate::ArtistItem>,
    pub albums: Vec<crate::AlbumItem>,
    pub tracks: Vec<TrackItem>,
}

/// The Home screen's rows.
#[derive(Debug, Clone, uniffi::Record)]
pub struct HomeRows {
    /// Albums by last play, newest first.
    pub recently_played: Vec<crate::AlbumItem>,
    /// Albums by date added, newest first.
    pub recently_added: Vec<crate::AlbumItem>,
    pub most_played: Vec<TrackItem>,
    pub album_count: u32,
    pub track_count: u64,
}

pub(crate) fn album_item(a: Album) -> crate::AlbumItem {
    crate::AlbumItem {
        id: a.id.0,
        title: a.title,
        artist: a.artist_display,
        year: a.year,
        track_count: a.track_count,
        duration_ms: a.duration_ms,
    }
}

fn artist_item(a: tonearm_core::model::Artist) -> crate::ArtistItem {
    crate::ArtistItem {
        id: a.id.0,
        name: a.name,
        album_count: a.album_count,
        track_count: a.track_count,
    }
}

fn order(descending: bool) -> SortOrder {
    if descending {
        SortOrder::Desc
    } else {
        SortOrder::Asc
    }
}

#[uniffi::export]
impl Core {
    pub fn albums_sorted(
        &self,
        by: AlbumOrder,
        descending: bool,
    ) -> Result<Vec<crate::AlbumItem>, CoreError> {
        let sort = match by {
            AlbumOrder::Title => AlbumSort::Title,
            AlbumOrder::Artist => AlbumSort::Artist,
            AlbumOrder::Year => AlbumSort::Year,
            AlbumOrder::Recent => AlbumSort::DateAdded,
        };
        let db = self.app().library();
        Ok(
            all_pages(|p| db.albums(&LibraryFilter::default(), sort, order(descending), p))?
                .into_iter()
                .map(album_item)
                .collect(),
        )
    }

    pub fn tracks_sorted(
        &self,
        by: TrackOrder,
        descending: bool,
    ) -> Result<Vec<TrackItem>, CoreError> {
        let sort = match by {
            TrackOrder::Title => TrackSort::Title,
            TrackOrder::Artist => TrackSort::Artist,
            TrackOrder::Album => TrackSort::Album,
            TrackOrder::Recent => TrackSort::DateAdded,
            TrackOrder::Duration => TrackSort::Duration,
        };
        let db = self.app().library();
        Ok(
            all_pages(|p| db.tracks(&LibraryFilter::default(), sort, order(descending), p))?
                .iter()
                .map(track_item)
                .collect(),
        )
    }

    pub fn genres(&self) -> Result<Vec<GenreItem>, CoreError> {
        let db = self.app().library();
        Ok(all_pages(|p| db.genres(&LibraryFilter::default(), p))?
            .into_iter()
            .map(|g| GenreItem {
                id: g.id.0,
                name: g.name,
                track_count: g.track_count,
            })
            .collect())
    }

    pub fn genre_tracks(&self, genre_id: i64) -> Result<Vec<TrackItem>, CoreError> {
        let db = self.app().library();
        Ok(all_pages(|p| db.genre_tracks(GenreId(genre_id), p))?
            .iter()
            .map(track_item)
            .collect())
    }

    pub fn playlists(&self) -> Result<Vec<PlaylistItem>, CoreError> {
        Ok(self
            .app()
            .library()
            .playlists()
            .map_err(failed)?
            .into_iter()
            .map(|p| PlaylistItem {
                id: p.id,
                name: p.name,
                entries: p.entries,
                duration_ms: p.duration_ms,
            })
            .collect())
    }

    pub fn playlist_page(&self, playlist_id: i64) -> Result<PlaylistPage, CoreError> {
        let db = self.app().library();
        let p = db.playlist(playlist_id).map_err(failed)?;
        let entries = db.playlist_entries(playlist_id).map_err(failed)?;
        let tracks: Vec<TrackItem> = entries
            .iter()
            .filter_map(|e| e.track.as_ref().map(track_item))
            .collect();
        Ok(PlaylistPage {
            unmatched: (entries.len() - tracks.len()) as u32,
            playlist: PlaylistItem {
                id: p.id,
                name: p.name,
                entries: p.entries,
                duration_ms: p.duration_ms,
            },
            tracks,
        })
    }

    /// Saves the queue as a new playlist; returns its id.
    pub fn save_queue_as_playlist(&self, name: String) -> Result<i64, CoreError> {
        self.app().save_queue_as_playlist(&name).map_err(failed)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> Result<(), CoreError> {
        self.app()
            .library()
            .delete_playlist(playlist_id)
            .map(|_| ())
            .map_err(failed)
    }

    pub fn album_page(&self, album_id: i64) -> Result<AlbumPage, CoreError> {
        let d = self
            .app()
            .library()
            .album(AlbumId(album_id))
            .map_err(failed)?;
        Ok(AlbumPage {
            tracks: d.tracks.iter().map(track_item).collect(),
            album: album_item(d.album),
        })
    }

    pub fn artist_page(&self, artist_id: i64) -> Result<ArtistPage, CoreError> {
        let db = self.app().library();
        let id = ArtistId(artist_id);
        let artist = db
            .artist(id)
            .map_err(failed)?
            .ok_or_else(|| failed(format!("no artist {artist_id}")))?;
        Ok(ArtistPage {
            artist: artist_item(artist),
            albums: db
                .artist_albums(id)
                .map_err(failed)?
                .into_iter()
                .map(album_item)
                .collect(),
            tracks: all_pages(|p| db.artist_tracks(id, p))?
                .iter()
                .map(track_item)
                .collect(),
        })
    }

    /// Instant search, grouped (at most `limit` per group).
    pub fn search_groups(&self, query: String, limit: u32) -> Result<SearchGroups, CoreError> {
        let r = self
            .app()
            .library()
            .search(&query, &LibraryFilter::default(), limit.clamp(1, 200))
            .map_err(failed)?;
        Ok(SearchGroups {
            artists: r.artists.into_iter().map(artist_item).collect(),
            albums: r.albums.into_iter().map(album_item).collect(),
            tracks: r.tracks.iter().map(track_item).collect(),
        })
    }

    pub fn home_rows(&self, limit: u32) -> Result<HomeRows, CoreError> {
        let db = self.app().library();
        let limit = limit.clamp(1, 100);
        let all = LibraryFilter::default();
        Ok(HomeRows {
            recently_played: db
                .recently_played_albums(limit)
                .map_err(failed)?
                .into_iter()
                .map(album_item)
                .collect(),
            recently_added: db
                .albums(
                    &all,
                    AlbumSort::DateAdded,
                    SortOrder::Desc,
                    Page::new(0, limit),
                )
                .map_err(failed)?
                .into_iter()
                .map(album_item)
                .collect(),
            most_played: db
                .most_played_tracks(limit)
                .map_err(failed)?
                .iter()
                .map(track_item)
                .collect(),
            album_count: db.album_count(&all).map_err(failed)? as u32,
            track_count: db.track_count(&all).map_err(failed)?,
        })
    }

    /// Plays the tracks of `ids` shuffled (shuffle on, random start).
    pub fn play_shuffled(&self, track_ids: Vec<i64>) -> Result<(), CoreError> {
        if track_ids.is_empty() {
            return Ok(());
        }
        self.command(crate::Command::SetShuffle { on: true })?;
        let start = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0) as usize)
            % track_ids.len();
        self.play_tracks(track_ids, start as u32)
    }
}
