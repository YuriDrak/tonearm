//! Shared SQL fragments, filters and row mappers.

use rusqlite::Row;
use rusqlite::types::Value;
use tonearm_core::model::{Album, AudioFormat, LibraryFilter, MediaKind, ReplayGain, Track};
use tonearm_core::{AlbumId, LibraryId, ProviderId, TimestampMs, TrackId};

pub(crate) fn now_ms() -> TimestampMs {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Columns for [`map_track`]; requires `track t LEFT JOIN album a ON a.id = t.album_id`.
pub(crate) const TRACK_COLS: &str = "t.id, t.provider_id, t.library_id, t.remote_id, t.title, t.album_id, a.title, \
     t.artist_display, t.track_no, t.disc_no, t.duration_ms, t.year, t.path, t.container, t.codec, \
     t.bitrate_kbps, t.sample_rate, t.bit_depth, t.channels, t.rg_track_gain, t.rg_track_peak, \
     t.rg_album_gain, t.rg_album_peak, t.explicit, t.date_added, t.mbid, t.isrc";

pub(crate) const TRACK_FROM: &str = "track t LEFT JOIN album a ON a.id = t.album_id";

pub(crate) fn map_track(r: &Row<'_>) -> rusqlite::Result<Track> {
    Ok(Track {
        id: TrackId(r.get(0)?),
        provider_id: ProviderId(r.get(1)?),
        library_id: r.get::<_, Option<i64>>(2)?.map(LibraryId),
        remote_id: r.get(3)?,
        title: r.get(4)?,
        album_id: r.get::<_, Option<i64>>(5)?.map(AlbumId),
        album_title: r.get(6)?,
        artist_display: r.get(7)?,
        track_no: r.get(8)?,
        disc_no: r.get(9)?,
        duration_ms: r.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
        year: r.get(11)?,
        path: r.get(12)?,
        format: AudioFormat {
            container: r.get(13)?,
            codec: r.get(14)?,
            bitrate_kbps: r.get(15)?,
            sample_rate: r.get(16)?,
            bit_depth: r.get(17)?,
            channels: r.get(18)?,
        },
        replay_gain: ReplayGain {
            track_gain_db: r.get(19)?,
            track_peak: r.get(20)?,
            album_gain_db: r.get(21)?,
            album_peak: r.get(22)?,
        },
        explicit: r.get(23)?,
        date_added: r.get(24)?,
        mbid: r.get(25)?,
        isrc: r.get(26)?,
    })
}

/// Columns for [`map_album`]; requires `album a JOIN track t` grouped by `a.id`.
pub(crate) const ALBUM_COLS: &str = "a.id, a.provider_id, a.title, a.artist_display, a.year, a.compilation, \
     COUNT(t.id), COALESCE(SUM(t.duration_ms), 0), a.date_added";

pub(crate) fn map_album(r: &Row<'_>) -> rusqlite::Result<Album> {
    Ok(Album {
        id: AlbumId(r.get(0)?),
        provider_id: ProviderId(r.get(1)?),
        title: r.get(2)?,
        artist_display: r.get(3)?,
        year: r.get(4)?,
        compilation: r.get(5)?,
        track_count: r.get(6)?,
        duration_ms: r.get::<_, i64>(7)?.max(0) as u64,
        date_added: r.get(8)?,
    })
}

/// Builds the visibility + filter predicate on alias `t` (track).
/// Tracks in excluded libraries are always hidden (A01 §2.1).
pub(crate) fn track_filter(f: &LibraryFilter, params: &mut Vec<Value>) -> String {
    let mut c = vec![
        "(t.library_id IS NULL OR t.library_id NOT IN (SELECT id FROM source_library WHERE excluded = 1))"
            .to_owned(),
    ];
    if !f.providers.is_empty() {
        let marks = vec!["?"; f.providers.len()].join(",");
        c.push(format!("t.provider_id IN ({marks})"));
        params.extend(f.providers.iter().map(|p| Value::Integer(p.0)));
    }
    if let Some(kind) = f.media_kind {
        let base = "t.library_id IN (SELECT id FROM source_library WHERE media_kind = ?)";
        // Tracks without a library are treated as music.
        c.push(if kind == MediaKind::Music {
            format!("(t.library_id IS NULL OR {base})")
        } else {
            base.to_owned()
        });
        params.push(Value::Text(kind.as_str().to_owned()));
    }
    if f.favourites_only {
        c.push(
            "EXISTS (SELECT 1 FROM track_user u WHERE u.track_id = t.id AND u.favourite = 1)"
                .to_owned(),
        );
    }
    c.join(" AND ")
}

pub(crate) fn order_sql(o: tonearm_core::model::SortOrder) -> &'static str {
    match o {
        tonearm_core::model::SortOrder::Asc => "ASC",
        tonearm_core::model::SortOrder::Desc => "DESC",
    }
}

/// Turns free text into an FTS5 query: every token must match as a prefix.
/// Quotes are escaped so user input can never inject FTS syntax.
pub(crate) fn fts_query(input: &str) -> Option<String> {
    let tokens: Vec<String> = input
        .split(|c: char| c.is_whitespace() || (c.is_ascii_punctuation() && c != '\''))
        .filter(|t| !t.is_empty())
        .take(16)
        .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
        .collect();
    (!tokens.is_empty()).then(|| tokens.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_tokens() {
        assert_eq!(
            fts_query("  abbey  ro ").as_deref(),
            Some("\"abbey\"* \"ro\"*")
        );
        assert_eq!(
            fts_query("a\"b OR c").as_deref(),
            Some("\"a\"* \"b\"* \"OR\"* \"c\"*")
        );
        assert_eq!(fts_query(" - ").as_deref(), None);
    }
}
