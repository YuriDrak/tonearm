//! Tag reading for file providers (A01 §3.1, A06 §F6.10).
//!
//! Works on any `Read + Seek` source, so the same code serves local files,
//! Android content URIs and (later) remote byte streams.

use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};
use std::io::{Read, Seek};
use std::path::Path;
use tonearm_core::model::{
    AlbumInput, ArtistCredit, ArtistRole, AudioFormat, ReplayGain, TagOptions, TrackInput,
};
use tonearm_core::{LibraryId, ProviderId, TimestampMs};

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error("unsupported or unrecognised audio file")]
    Unsupported,
    #[error("unreadable audio file: {0}")]
    Parse(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// File facts known before reading tags.
#[derive(Debug, Clone, PartialEq)]
pub struct FileFacts<'a> {
    pub provider_id: ProviderId,
    pub library_id: Option<LibraryId>,
    /// Stable identity within the provider (absolute path for local files).
    pub remote_id: &'a str,
    pub path: &'a Path,
    pub size: u64,
    pub mtime_ms: TimestampMs,
}

/// Extensions the scanner considers audio. Formats lofty cannot parse
/// (e.g. WMA, TTA, DSF variants) are still listed so they are reported, not ignored silently.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "mp2", "flac", "ogg", "oga", "opus", "spx", "m4a", "m4b", "mp4", "aac", "alac", "wav",
    "wave", "aif", "aiff", "aifc", "wv", "ape", "mpc", "dsf", "dff", "wma", "asf", "tta", "mka",
];

pub fn is_audio_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn split_values(values: Vec<String>, separators: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in values {
        let mut parts = vec![v];
        for sep in separators.iter().filter(|s| !s.is_empty()) {
            parts = parts
                .iter()
                .flat_map(|p| p.split(sep.as_str()).map(str::to_owned).collect::<Vec<_>>())
                .collect();
        }
        for p in parts {
            let p = p.trim();
            if !p.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(p)) {
                out.push(p.to_owned());
            }
        }
    }
    out
}

fn strings(tag: &Tag, key: ItemKey) -> Vec<String> {
    tag.get_strings(key)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn first(tag: &Tag, key: ItemKey) -> Option<String> {
    strings(tag, key).into_iter().next()
}

/// Parses "-6.50 dB", "+1.2 dB", "−3 dB" (Unicode minus) → dB.
pub fn parse_gain(s: &str) -> Option<f64> {
    let t = s.trim().replace('\u{2212}', "-");
    let t = t.trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace());
    t.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && v.abs() < 100.0)
}

/// R128 gains are Q7.8 fixed point relative to −23 LUFS. Converted to the
/// ReplayGain 2.0 reference (−18 LUFS) by adding 5 dB, so one column serves both.
pub fn parse_r128(s: &str) -> Option<f64> {
    s.trim()
        .parse::<i32>()
        .ok()
        .map(|q| f64::from(q) / 256.0 + 5.0)
}

fn parse_peak(s: &str) -> Option<f64> {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn codec_name(ft: FileType) -> (&'static str, Option<&'static str>) {
    match ft {
        FileType::Aac => ("adts", Some("aac")),
        FileType::Aiff => ("aiff", Some("pcm")),
        FileType::Ape => ("ape", Some("ape")),
        FileType::Flac => ("flac", Some("flac")),
        FileType::Mpeg => ("mpeg", Some("mp3")),
        FileType::Mp4 => ("mp4", None), // AAC or ALAC; decoder decides
        FileType::Mpc => ("mpc", Some("musepack")),
        FileType::Opus => ("ogg", Some("opus")),
        FileType::Vorbis => ("ogg", Some("vorbis")),
        FileType::Speex => ("ogg", Some("speex")),
        FileType::Wav => ("wav", Some("pcm")),
        FileType::WavPack => ("wavpack", Some("wavpack")),
        FileType::Dsf => ("dsf", Some("dsd")),
        FileType::Dff => ("dff", Some("dsd")),
        _ => ("unknown", None),
    }
}

fn title_from_path(p: &Path) -> String {
    p.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .replace('_', " ")
}

/// Reads tags and stream properties into a [`TrackInput`].
///
/// Files without tags still produce a track (title from the file name), so a
/// badly tagged collection is browsable. Files lofty cannot parse are errors.
pub fn read_track<R: Read + Seek>(
    reader: R,
    facts: &FileFacts<'_>,
    opts: &TagOptions,
) -> Result<TrackInput, TagError> {
    let probe = Probe::new(reader).guess_file_type()?;
    if probe.file_type().is_none() {
        return Err(TagError::Unsupported);
    }
    let file = probe.read().map_err(|e| TagError::Parse(e.to_string()))?;
    let props = file.properties();
    let (container, codec) = codec_name(file.file_type());

    let mut t = TrackInput::new(
        facts.provider_id,
        facts.remote_id,
        title_from_path(facts.path),
    );
    t.library_id = facts.library_id;
    t.path = Some(facts.path.to_string_lossy().into_owned());
    t.size_bytes = Some(facts.size);
    t.mtime_ms = Some(facts.mtime_ms);
    t.date_added = Some(facts.mtime_ms);
    let duration = props.duration().as_millis() as u64;
    t.duration_ms = (duration > 0).then_some(duration);
    t.format = AudioFormat {
        container: Some(container.to_owned()),
        codec: codec.map(str::to_owned),
        bitrate_kbps: props.audio_bitrate().or(props.overall_bitrate()),
        sample_rate: props.sample_rate(),
        bit_depth: props.bit_depth(),
        channels: props.channels(),
    };

    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else {
        return Ok(t);
    };
    if let Some(title) = tag
        .title()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        t.title = title;
    }
    let seps = &opts.artist_separators;
    let mut artist_values = strings(tag, ItemKey::TrackArtists);
    if artist_values.is_empty() {
        artist_values = strings(tag, ItemKey::TrackArtist);
    }
    let artists = split_values(artist_values, seps);
    t.artists = artists.iter().map(ArtistCredit::artist).collect();
    for (key, role) in [
        (ItemKey::Composer, ArtistRole::Composer),
        (ItemKey::Conductor, ArtistRole::Conductor),
        (ItemKey::Lyricist, ArtistRole::Lyricist),
        (ItemKey::Arranger, ArtistRole::Arranger),
        (ItemKey::Remixer, ArtistRole::Remixer),
        (ItemKey::Producer, ArtistRole::Producer),
        (ItemKey::Performer, ArtistRole::Performer),
    ] {
        for name in split_values(strings(tag, key), seps) {
            t.artists.push(ArtistCredit { name, role });
        }
    }
    t.genres = split_values(strings(tag, ItemKey::Genre), &opts.genre_separators);
    t.track_no = tag.track().filter(|n| *n > 0);
    t.disc_no = tag.disk().filter(|n| *n > 0);

    let year_tag =
        first(tag, ItemKey::Year).and_then(|y| y.get(..4).and_then(|y| y.parse::<i32>().ok()));
    let date_year = tag.date().map(|d| i32::from(d.year)).filter(|y| *y > 0);
    t.year = if opts.prefer_year_tag {
        year_tag.or(date_year)
    } else {
        date_year.or(year_tag)
    };

    t.replay_gain = ReplayGain {
        track_gain_db: first(tag, ItemKey::ReplayGainTrackGain)
            .and_then(|s| parse_gain(&s))
            .or_else(|| first(tag, ItemKey::R128TrackGain).and_then(|s| parse_r128(&s))),
        track_peak: first(tag, ItemKey::ReplayGainTrackPeak).and_then(|s| parse_peak(&s)),
        album_gain_db: first(tag, ItemKey::ReplayGainAlbumGain)
            .and_then(|s| parse_gain(&s))
            .or_else(|| first(tag, ItemKey::R128AlbumGain).and_then(|s| parse_r128(&s))),
        album_peak: first(tag, ItemKey::ReplayGainAlbumPeak).and_then(|s| parse_peak(&s)),
    };
    t.explicit =
        !opts.ignore_explicit && first(tag, ItemKey::ParentalAdvisory).is_some_and(|v| v == "1");
    t.bpm = first(tag, ItemKey::Bpm)
        .or_else(|| first(tag, ItemKey::IntegerBpm))
        .and_then(|b| b.parse::<f32>().ok())
        .filter(|b| b.is_finite() && *b > 0.0);
    t.isrc = first(tag, ItemKey::Isrc);
    t.comment = tag
        .comment()
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty());
    let release_mbid = if opts.ignore_mbids {
        None
    } else {
        first(tag, ItemKey::MusicBrainzReleaseId)
    };
    if !opts.ignore_mbids {
        t.mbid = first(tag, ItemKey::MusicBrainzRecordingId);
    }

    if let Some(album) = tag
        .album()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let album_artists = split_values(strings(tag, ItemKey::AlbumArtist), seps);
        let mut parts = Vec::new();
        if opts.split_albums_by.folder
            && let Some(dir) = facts.path.parent()
        {
            parts.push(format!("dir:{}", dir.to_string_lossy()));
        }
        if opts.split_albums_by.mbid
            && let Some(m) = &release_mbid
        {
            parts.push(format!("mbid:{m}"));
        }
        t.album = Some(AlbumInput {
            title: album,
            artists: album_artists,
            year: t.year,
            remote_id: None,
            discriminator: (!parts.is_empty()).then(|| parts.join("|")),
            compilation: first(tag, ItemKey::FlagCompilation).is_some_and(|v| v == "1"),
            mbid: release_mbid,
            art_ref: None,
        });
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_parse_in_common_spellings() {
        assert_eq!(parse_gain("-6.50 dB"), Some(-6.5));
        assert_eq!(parse_gain("+1.2 dB"), Some(1.2));
        assert_eq!(parse_gain("\u{2212}3 dB"), Some(-3.0));
        assert_eq!(parse_gain("garbage"), None);
        assert_eq!(
            parse_r128("-1280"),
            Some(0.0),
            "−5 dB re −23 LUFS = 0 dB re −18 LUFS"
        );
        assert_eq!(parse_r128("0"), Some(5.0));
    }

    #[test]
    fn values_split_and_dedupe() {
        let seps = vec![";".to_owned()];
        assert_eq!(
            split_values(vec!["A; B".into(), "b".into(), "AC/DC".into()], &seps),
            vec!["A", "B", "AC/DC"]
        );
    }

    #[test]
    fn audio_extension_filter() {
        assert!(is_audio_path(Path::new("/x/Song.FLAC")));
        assert!(!is_audio_path(Path::new("/x/cover.jpg")));
        assert!(!is_audio_path(Path::new("/x/noext")));
    }
}
