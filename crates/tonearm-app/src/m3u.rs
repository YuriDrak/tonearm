//! M3U / M3U8 playlists (A04 §F4.3): extended (`#EXTM3U`/`#EXTINF`) and plain.
//!
//! Reading accepts what other players write: a UTF-8 BOM, CRLF line ends,
//! relative paths (resolved against the playlist's folder), Windows
//! separators, `file://` URLs and stream URLs. Writing produces extended M3U
//! with paths relative to the playlist's folder when possible.

use std::path::{Component, Path, PathBuf};

/// One playlist line with its `#EXTINF` data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3uEntry {
    /// An absolute path, or a URL for non-file entries.
    pub location: String,
    pub title: Option<String>,
    pub duration_ms: Option<u64>,
}

impl M3uEntry {
    /// The local path, when the entry is a file.
    pub fn path(&self) -> Option<&Path> {
        (!is_url(&self.location)).then(|| Path::new(&self.location))
    }
}

fn is_url(s: &str) -> bool {
    match s.split_once("://") {
        Some((scheme, _)) => {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        }
        None => false,
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Lexically removes `.` and `..` (the file may not exist).
fn normalise(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Parses playlist text. Relative paths are resolved against `base` (the
/// playlist's folder) when given.
pub fn parse(text: &str, base: Option<&Path>) -> Vec<M3uEntry> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut pending: Option<(Option<u64>, Option<String>)> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            let (dur, title) = info.split_once(',').unwrap_or((info, ""));
            // The duration may be followed by attributes: `123 tvg-id="x"`.
            let secs = dur
                .split_whitespace()
                .next()
                .and_then(|d| d.parse::<f64>().ok());
            let duration_ms = secs
                .filter(|s| *s > 0.0)
                .map(|s| (s * 1000.0).round() as u64);
            let title = Some(title.trim().to_owned()).filter(|t| !t.is_empty());
            pending = Some((duration_ms, title));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let location = if let Some(rest) = line.strip_prefix("file://") {
            // file:///abs/path or file://localhost/abs/path
            let rest = rest.strip_prefix("localhost").unwrap_or(rest);
            percent_decode(rest)
        } else if is_url(line) {
            line.to_owned()
        } else {
            let unix = if line.contains('\\') && !line.contains('/') {
                line.replace('\\', "/")
            } else {
                line.to_owned()
            };
            let p = Path::new(&unix);
            let abs = match base {
                Some(b) if p.is_relative() => b.join(p),
                _ => p.to_path_buf(),
            };
            normalise(&abs).to_string_lossy().into_owned()
        };
        let (duration_ms, title) = pending.take().unwrap_or((None, None));
        out.push(M3uEntry {
            location,
            title,
            duration_ms,
        });
    }
    out
}

/// Writes extended M3U. Paths under `base` are written relative to it.
pub fn write(entries: &[M3uEntry], base: Option<&Path>) -> String {
    let mut s = String::from("#EXTM3U\n");
    for e in entries {
        let secs = e.duration_ms.map_or(-1, |d| ((d + 500) / 1000) as i64);
        s.push_str(&format!(
            "#EXTINF:{secs},{}\n",
            e.title.as_deref().unwrap_or("")
        ));
        let loc = match (e.path(), base) {
            (Some(p), Some(b)) => p
                .strip_prefix(b)
                .map(|r| r.to_string_lossy().into_owned())
                .unwrap_or_else(|_| e.location.clone()),
            _ => e.location.clone(),
        };
        s.push_str(&loc);
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_other_players_write() {
        let text = "\u{feff}#EXTM3U\r\n\
            #EXTINF:215,Artist - First\r\n\
            Album/01 First.flac\r\n\
            # a comment\r\n\
            \r\n\
            ../Other/02.mp3\r\n\
            #EXTINF:-1,Radio\r\n\
            http://radio.example/stream\r\n\
            #EXTINF:61.5 tvg-id=\"x\",Spaced\r\n\
            file:///music/With%20Space.ogg\r\n\
            Windows\\Dir\\track.m4a\r\n\
            /abs/path.wav\r\n";
        let e = parse(text, Some(Path::new("/music/lists")));
        let locs: Vec<&str> = e.iter().map(|x| x.location.as_str()).collect();
        assert_eq!(
            locs,
            [
                "/music/lists/Album/01 First.flac",
                "/music/Other/02.mp3",
                "http://radio.example/stream",
                "/music/With Space.ogg",
                "/music/lists/Windows/Dir/track.m4a",
                "/abs/path.wav",
            ]
        );
        assert_eq!(e[0].title.as_deref(), Some("Artist - First"));
        assert_eq!(e[0].duration_ms, Some(215_000));
        assert_eq!(e[1].title, None, "EXTINF applies to the next entry only");
        assert_eq!(e[2].duration_ms, None);
        assert_eq!(e[3].duration_ms, Some(61_500));
        assert!(e[2].path().is_none());
    }

    #[test]
    fn round_trip_with_relative_paths() {
        let entries = vec![
            M3uEntry {
                location: "/m/a/1.flac".into(),
                title: Some("A - One".into()),
                duration_ms: Some(1_499),
            },
            M3uEntry {
                location: "/elsewhere/2.mp3".into(),
                title: None,
                duration_ms: None,
            },
            M3uEntry {
                location: "https://x.example/s".into(),
                title: Some("S".into()),
                duration_ms: None,
            },
        ];
        let text = write(&entries, Some(Path::new("/m")));
        assert_eq!(
            text,
            "#EXTM3U\n#EXTINF:1,A - One\na/1.flac\n#EXTINF:-1,\n/elsewhere/2.mp3\n#EXTINF:-1,S\nhttps://x.example/s\n"
        );
        let back = parse(&text, Some(Path::new("/m")));
        assert_eq!(back[0].location, "/m/a/1.flac");
        assert_eq!(back[1].location, "/elsewhere/2.mp3");
        assert_eq!(back[2].location, "https://x.example/s");
        assert_eq!(back[0].duration_ms, Some(1_000));
    }
}
