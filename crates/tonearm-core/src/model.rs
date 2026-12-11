//! Library entities (spec A01, A02, A09). Stored shapes live in `tonearm-library`;
//! these are the values passed between crates.

use crate::TimestampMs;
use crate::error::CoreError;
use crate::ids::*;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident, $what:literal { $($variant:ident => $s:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $s)] $variant),* }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),*];
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $s),* }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = CoreError;
            fn from_str(s: &str) -> Result<Self, CoreError> {
                match s {
                    $($s => Ok($name::$variant),)*
                    _ => Err(CoreError::UnknownValue { what: $what, value: s.to_owned() }),
                }
            }
        }
    };
}

string_enum!(
    /// Provider families (spec A01 §1). Wire names match PROTOCOL.md `MediaRef.source.kind`.
    ProviderKind, "provider kind" {
        Local => "local",
        Smb => "smb",
        Webdav => "webdav",
        Subsonic => "subsonic",
        Jellyfin => "jellyfin",
        Emby => "emby",
        Plex => "plex",
        Kodi => "kodi",
        Audiobookshelf => "audiobookshelf",
        GoogleDrive => "gdrive",
        OneDrive => "onedrive",
        Dropbox => "dropbox",
        Box => "box",
        PCloud => "pcloud",
    }
);

impl ProviderKind {
    /// File providers read tags themselves; API providers get metadata from a server (A01 §1).
    pub fn is_file_provider(self) -> bool {
        matches!(
            self,
            ProviderKind::Local
                | ProviderKind::Smb
                | ProviderKind::Webdav
                | ProviderKind::GoogleDrive
                | ProviderKind::OneDrive
                | ProviderKind::Dropbox
                | ProviderKind::Box
                | ProviderKind::PCloud
        )
    }
}

string_enum!(
    /// Per-library media type (A01 §2.1: "Music or Audiobook for each folder").
    MediaKind, "media kind" {
        Music => "music",
        Audiobook => "audiobook",
    }
);

string_enum!(
    /// Credit roles linking artists to tracks.
    ArtistRole, "artist role" {
        Artist => "artist",
        Composer => "composer",
        Conductor => "conductor",
        Lyricist => "lyricist",
        Arranger => "arranger",
        Performer => "performer",
        Remixer => "remixer",
        Producer => "producer",
    }
);

/// Provider flags common to all kinds (A01 §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderFlags {
    pub wifi_only: bool,
    pub auto_image_cache: bool,
    pub auto_offline_cache: bool,
    pub auto_playlist_import: bool,
}

/// A configured media provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    pub id: ProviderId,
    pub kind: ProviderKind,
    pub name: String,
    pub display_order: i64,
    /// Kind-specific, non-secret configuration (URL, share, options…).
    pub config: serde_json::Value,
    /// Reference into the platform secret store; never the secret itself.
    pub secret_ref: Option<String>,
    pub flags: ProviderFlags,
    pub created_at: TimestampMs,
}

/// Data needed to create a provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewProvider {
    pub kind: ProviderKind,
    pub name: String,
    pub config: serde_json::Value,
    pub secret_ref: Option<String>,
    pub flags: ProviderFlags,
}

/// A server library or a chosen folder (A01 §2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceLibrary {
    pub id: LibraryId,
    pub provider_id: ProviderId,
    pub remote_id: String,
    pub name: String,
    pub media_kind: MediaKind,
    pub excluded: bool,
    pub auto_cache: bool,
}

/// ReplayGain values in dB / linear peak (A16 §4).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ReplayGain {
    pub track_gain_db: Option<f64>,
    pub track_peak: Option<f64>,
    pub album_gain_db: Option<f64>,
    pub album_peak: Option<f64>,
}

/// Technical properties of the audio stream.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AudioFormat {
    pub container: Option<String>,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtistCredit {
    pub name: String,
    pub role: ArtistRole,
}

impl ArtistCredit {
    pub fn artist(name: impl Into<String>) -> Self {
        ArtistCredit {
            name: name.into(),
            role: ArtistRole::Artist,
        }
    }
}

/// Album information attached to a scanned or synced track.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AlbumInput {
    pub title: String,
    pub artists: Vec<String>,
    pub year: Option<i32>,
    /// Server-side album ID for API providers.
    pub remote_id: Option<String>,
    /// Extra split criterion for file providers (folder, MBID, version).
    pub discriminator: Option<String>,
    pub compilation: bool,
    pub mbid: Option<String>,
    /// Provider reference to the album's artwork, when the provider has one.
    #[serde(default)]
    pub art_ref: Option<String>,
}

/// A track as delivered by a source (scanner or server sync). The library
/// resolves album, artists and genres to IDs when it upserts this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackInput {
    pub provider_id: ProviderId,
    pub library_id: Option<LibraryId>,
    /// Stable ID within the provider (server ID, or path for file providers).
    pub remote_id: String,
    pub title: String,
    pub album: Option<AlbumInput>,
    pub artists: Vec<ArtistCredit>,
    pub genres: Vec<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration_ms: Option<u64>,
    pub year: Option<i32>,
    pub path: Option<String>,
    pub size_bytes: Option<u64>,
    pub mtime_ms: Option<TimestampMs>,
    pub format: AudioFormat,
    pub replay_gain: ReplayGain,
    pub mbid: Option<String>,
    pub isrc: Option<String>,
    pub explicit: bool,
    pub bpm: Option<f32>,
    pub comment: Option<String>,
    /// When the source first saw the track; kept stable across re-syncs.
    pub date_added: Option<TimestampMs>,
}

impl TrackInput {
    /// Minimal input, mainly for tests and simple sources.
    pub fn new(
        provider_id: ProviderId,
        remote_id: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        TrackInput {
            provider_id,
            library_id: None,
            remote_id: remote_id.into(),
            title: title.into(),
            album: None,
            artists: Vec::new(),
            genres: Vec::new(),
            track_no: None,
            disc_no: None,
            duration_ms: None,
            year: None,
            path: None,
            size_bytes: None,
            mtime_ms: None,
            format: AudioFormat::default(),
            replay_gain: ReplayGain::default(),
            mbid: None,
            isrc: None,
            explicit: false,
            bpm: None,
            comment: None,
            date_added: None,
        }
    }

    /// Checks invariants before storage.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.remote_id.trim().is_empty() {
            return Err(CoreError::invalid("remote_id", "empty"));
        }
        if self.title.trim().is_empty() {
            return Err(CoreError::invalid("title", "empty"));
        }
        if let Some(a) = &self.album
            && a.title.trim().is_empty()
        {
            return Err(CoreError::invalid("album.title", "empty"));
        }
        if self.bpm.is_some_and(|b| !b.is_finite() || b < 0.0) {
            return Err(CoreError::invalid("bpm", "not a positive number"));
        }
        Ok(())
    }
}

/// A stored track with resolved relations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub provider_id: ProviderId,
    pub library_id: Option<LibraryId>,
    pub remote_id: String,
    pub title: String,
    pub album_id: Option<AlbumId>,
    pub album_title: Option<String>,
    /// Display string for the main credited artists ("A, B").
    pub artist_display: String,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration_ms: Option<u64>,
    pub year: Option<i32>,
    pub path: Option<String>,
    pub format: AudioFormat,
    pub replay_gain: ReplayGain,
    pub explicit: bool,
    pub date_added: TimestampMs,
    /// MusicBrainz recording ID.
    #[serde(default)]
    pub mbid: Option<String>,
    #[serde(default)]
    pub isrc: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Album {
    pub id: AlbumId,
    pub provider_id: ProviderId,
    pub title: String,
    pub artist_display: String,
    pub year: Option<i32>,
    pub compilation: bool,
    pub track_count: u32,
    pub duration_ms: u64,
    pub date_added: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artist {
    pub id: ArtistId,
    pub provider_id: ProviderId,
    pub name: String,
    pub track_count: u32,
    pub album_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Genre {
    pub id: GenreId,
    pub provider_id: ProviderId,
    pub name: String,
    pub track_count: u32,
}

/// Per-track user data. Kept separate from metadata so re-syncs never overwrite it (A09 §F9.2).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct TrackUser {
    /// 0–10 (half stars), `None` = unrated.
    pub rating: Option<u8>,
    pub favourite: bool,
    pub favourite_at: Option<TimestampMs>,
    pub play_count: u32,
    pub skip_count: u32,
    pub last_played: Option<TimestampMs>,
    pub last_skipped: Option<TimestampMs>,
    pub resume_ms: Option<u64>,
}

/// Outcome of one listening session for history (A09 §F9.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayOutcome {
    Played,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumSort {
    #[default]
    Title,
    Artist,
    Year,
    DateAdded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackSort {
    #[default]
    Title,
    Artist,
    Album,
    DateAdded,
    Duration,
}

/// Offset paging. Limits are clamped by the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub offset: u32,
    pub limit: u32,
}

impl Page {
    pub const MAX_LIMIT: u32 = 1000;
    pub fn new(offset: u32, limit: u32) -> Self {
        Page {
            offset,
            limit: limit.clamp(1, Self::MAX_LIMIT),
        }
    }
    pub fn first(limit: u32) -> Self {
        Self::new(0, limit)
    }
}

/// Library filter shared by list queries (A01 §5.4 global filter; more fields in later slices).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibraryFilter {
    /// Only these providers; empty = all.
    pub providers: Vec<ProviderId>,
    pub media_kind: Option<MediaKind>,
    pub favourites_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_round_trip_through_strings() {
        for k in ProviderKind::ALL {
            assert_eq!(k.as_str().parse::<ProviderKind>().unwrap(), *k);
            assert_eq!(
                serde_json::to_value(k).unwrap(),
                serde_json::json!(k.as_str())
            );
        }
        for r in ArtistRole::ALL {
            assert_eq!(r.as_str().parse::<ArtistRole>().unwrap(), *r);
        }
        assert!("ftp".parse::<ProviderKind>().is_err());
        assert!(ProviderKind::Smb.is_file_provider());
        assert!(!ProviderKind::Plex.is_file_provider());
    }

    #[test]
    fn track_input_validation() {
        let p = ProviderId(1);
        assert!(TrackInput::new(p, "a", "Song").validate().is_ok());
        assert!(TrackInput::new(p, " ", "Song").validate().is_err());
        assert!(TrackInput::new(p, "a", "").validate().is_err());
        let mut t = TrackInput::new(p, "a", "Song");
        t.bpm = Some(f32::NAN);
        assert!(t.validate().is_err());
    }

    #[test]
    fn page_limits_are_clamped() {
        assert_eq!(Page::new(0, 0).limit, 1);
        assert_eq!(Page::new(0, 50_000).limit, Page::MAX_LIMIT);
    }
}

/// Which fields must match for tracks to share an album (A01 §3.1 "Split albums by").
/// Title and album artists always participate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlbumSplit {
    /// Same title in different folders = different albums.
    pub folder: bool,
    /// Different MusicBrainz release IDs = different albums.
    pub mbid: bool,
}

impl Default for AlbumSplit {
    fn default() -> Self {
        AlbumSplit {
            folder: false,
            mbid: true,
        }
    }
}

/// Tag interpretation options for file providers (A01 §3.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TagOptions {
    /// Separators splitting artist / album-artist values (multi-value tags are always split).
    pub artist_separators: Vec<String>,
    pub genre_separators: Vec<String>,
    pub ignore_mbids: bool,
    /// Use the raw Year tag instead of the year of a full date tag.
    pub prefer_year_tag: bool,
    pub ignore_explicit: bool,
    pub split_albums_by: AlbumSplit,
}

impl Default for TagOptions {
    fn default() -> Self {
        TagOptions {
            artist_separators: vec![";".into()],
            genre_separators: vec![";".into(), "/".into()],
            ignore_mbids: false,
            prefer_year_tag: false,
            ignore_explicit: false,
            split_albums_by: AlbumSplit::default(),
        }
    }
}
