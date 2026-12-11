//! Album artwork (A02 §F2.9, A05 §F5.11): found, scaled and cached on disk.
//!
//! * Local files: the embedded front cover, else an image next to the files
//!   (`cover.jpg`, `folder.jpg`, `front.jpg`, `album.jpg`, then any image).
//! * Navidrome/Subsonic: `getCoverArt`; Jellyfin: the item's primary image.
//! * Every image is scaled to the requested size and stored as JPEG under
//!   `<data>/art/`. "No artwork" is remembered for a day, so lists do not
//!   retry missing covers on every scroll.

use crate::sources::SecretStore;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tonearm_core::AlbumId;
use tonearm_core::model::ProviderKind;
use tonearm_library::Database;
use tonearm_sources::http::Client;

/// Retry missing artwork after this long.
const MISSING_TTL: Duration = Duration::from_secs(24 * 3600);
/// Extension of "no artwork" markers (see [`Artwork::missing_marker`]).
const MISSING_SUFFIX: &str = "none2";
/// Images larger than this are not decoded (corrupt or hostile files).
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Artwork {
    db: Arc<Database>,
    secrets: Arc<SecretStore>,
    dir: PathBuf,
    client: Client,
}

/// How many of an album's files are opened looking for an embedded cover.
const EMBEDDED_TRIES: usize = 3;

/// Preferred image names, best first; any image is the last resort.
const FOLDER_NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart"];
/// Words marking scans that are not the front cover.
const NOT_FRONT: &[&str] = &[
    "back", "cd", "disc", "disk", "inlay", "inside", "tray", "booklet", "matrix", "obi",
];

fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "webp"
        )
    })
}

/// The embedded picture of an audio file, front cover first.
fn embedded(path: &Path) -> Option<Vec<u8>> {
    use lofty::file::TaggedFileExt;
    use lofty::picture::PictureType;
    let file = lofty::read_from_path(path).ok()?;
    let pics: Vec<&lofty::picture::Picture> =
        file.tags().iter().flat_map(|t| t.pictures()).collect();
    pics.iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pics.first())
        .map(|p| p.data().to_vec())
}

/// Ranks an image file name: lower is better.
fn image_rank(p: &Path) -> (usize, usize) {
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let words: Vec<&str> = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let named = FOLDER_NAMES
        .iter()
        .position(|n| stem == *n)
        .or_else(|| {
            FOLDER_NAMES
                .iter()
                .position(|n| words.contains(n))
                .map(|i| i + FOLDER_NAMES.len())
        })
        .unwrap_or(2 * FOLDER_NAMES.len());
    let not_front = words.iter().any(|w| NOT_FRONT.contains(w)) as usize;
    (not_front, named)
}

/// Folders where an album's images may be: each file's folder, and the
/// parent of disc folders ("CD1", "Disc 2").
fn album_dirs(tracks: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for t in tracks {
        let Some(dir) = t.parent() else { continue };
        let mut add = |d: &Path| {
            if !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_path_buf());
            }
        };
        add(dir);
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        let disc_folder = ["cd", "disc", "disk"].iter().any(|p| {
            name.strip_prefix(p)
                .is_some_and(|r| r.trim().chars().all(|c| c.is_ascii_digit()))
        });
        if disc_folder && let Some(parent) = dir.parent() {
            add(parent);
        }
    }
    dirs
}

/// The best image file in the album's folders.
fn folder_image(tracks: &[PathBuf]) -> Option<Vec<u8>> {
    let mut images: Vec<PathBuf> = album_dirs(tracks)
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten().map(|e| e.path()))
        .filter(|p| is_image(p))
        .collect();
    images.sort_by_key(|p| (image_rank(p), p.clone()));
    images.iter().find_map(|p| std::fs::read(p).ok())
}

/// Local artwork: an embedded cover in the first few files, else an image
/// in the album's folders.
fn local_art(tracks: &[PathBuf]) -> Option<Vec<u8>> {
    tracks
        .iter()
        .take(EMBEDDED_TRIES)
        .find_map(|t| embedded(t))
        .or_else(|| folder_image(tracks))
}

/// Scales `bytes` to fit `size`×`size` and encodes JPEG.
fn thumbnail(bytes: &[u8], size: u32) -> Option<Vec<u8>> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > size || img.height() > size {
        img.thumbnail(size, size)
    } else {
        img
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.to_rgb8()
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .ok()?;
    Some(out.into_inner())
}

fn read_limited(mut r: impl Read) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    r.by_ref()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() <= MAX_BYTES && !buf.is_empty()).then_some(buf)
}

impl Artwork {
    pub fn new(db: Arc<Database>, secrets: Arc<SecretStore>, data_dir: &Path) -> Self {
        Artwork {
            db,
            secrets,
            dir: data_dir.join("art"),
            client: Client::default(),
        }
    }

    fn cached(&self, album: AlbumId, size: u32) -> PathBuf {
        self.dir.join(format!("a{}-{size}.jpg", album.0))
    }

    /// "No artwork found" marker; the suffix changes whenever the lookup
    /// improves, so older markers are ignored.
    fn missing_marker(&self, album: AlbumId) -> PathBuf {
        self.dir.join(format!("a{}.{MISSING_SUFFIX}", album.0))
    }

    /// Forgets every "no artwork" result, e.g. after the app gains access to
    /// images or a rescan; cached covers are kept.
    pub fn retry_missing(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x != "jpg") {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// Path of the album's artwork scaled to `size`, fetching it when needed.
    /// Blocking (disk or network): call it off the UI thread.
    pub fn album(&self, album: AlbumId, size: u32) -> Option<PathBuf> {
        let size = size.clamp(32, 2048);
        let path = self.cached(album, size);
        if path.is_file() {
            return Some(path);
        }
        let marker = self.missing_marker(album);
        if let Ok(m) = std::fs::metadata(&marker)
            && m.modified()
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age < MISSING_TTL)
        {
            return None;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        match self.fetch(album, size).and_then(|b| thumbnail(&b, size)) {
            Some(jpg) => {
                let tmp = path.with_extension("tmp");
                std::fs::write(&tmp, jpg).ok()?;
                std::fs::rename(&tmp, &path).ok()?;
                let _ = std::fs::remove_file(&marker);
                Some(path)
            }
            None => {
                let _ = std::fs::write(&marker, b"");
                None
            }
        }
    }

    /// Forgets cached artwork (e.g. after a full sync).
    pub fn clear(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn fetch(&self, album: AlbumId, size: u32) -> Option<Vec<u8>> {
        let info = self.db.album_art_info(album).ok()?;
        let provider = self.db.get_provider(info.provider).ok()?;
        let secret = provider
            .secret_ref
            .as_deref()
            .and_then(|k| self.secrets.get(k));
        match provider.kind {
            ProviderKind::Local => {
                let tracks: Vec<PathBuf> = info.track_paths.iter().map(PathBuf::from).collect();
                local_art(&tracks)
            }
            ProviderKind::Subsonic => {
                let cfg =
                    tonearm_sources::subsonic::SubsonicConfig::from_json(&provider.config).ok()?;
                let url = cfg.url(
                    &secret?,
                    "getCoverArt.view",
                    &[("id", info.art_ref?), ("size", size.to_string())],
                );
                self.download(&url)
            }
            ProviderKind::Jellyfin | ProviderKind::Emby => {
                let cfg =
                    tonearm_sources::jellyfin::JellyfinConfig::from_json(&provider.config).ok()?;
                let url = format!(
                    "{}/Items/{}/Images/Primary?maxWidth={size}&format=Jpg&api_key={}",
                    cfg.base(),
                    info.art_ref?,
                    secret?
                );
                self.download(&url)
            }
            _ => None,
        }
    }

    fn download(&self, url: &str) -> Option<Vec<u8>> {
        // Covers wait for playback on a shared link (http::background_slot).
        let _slot = tonearm_sources::http::background_slot(std::time::Duration::from_secs(5));
        let r = self.client.reader(url).ok()?;
        if r.content_type().is_some_and(|t| !t.starts_with("image/")) {
            return None;
        }
        read_limited(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn thumbnails_keep_aspect_and_small_images() {
        let t = thumbnail(&png(1200, 600), 300).unwrap();
        let img = image::load_from_memory(&t).unwrap();
        assert_eq!((img.width(), img.height()), (300, 150));
        let small = image::load_from_memory(&thumbnail(&png(100, 100), 300).unwrap()).unwrap();
        assert_eq!(small.width(), 100, "never upscaled");
        assert!(thumbnail(b"not an image", 300).is_none());
    }

    #[test]
    fn folder_images_prefer_cover_names() {
        let dir = tempfile::tempdir().unwrap();
        let track = [dir.path().join("01.flac")];
        std::fs::write(dir.path().join("zzz.jpg"), b"z").unwrap();
        std::fs::write(dir.path().join("Folder.JPG"), b"folder").unwrap();
        std::fs::write(dir.path().join("cover.png"), b"cover").unwrap();
        assert_eq!(folder_image(&track).unwrap(), b"cover");
        std::fs::remove_file(dir.path().join("cover.png")).unwrap();
        assert_eq!(folder_image(&track).unwrap(), b"folder");
    }

    #[test]
    fn scans_of_the_disc_or_back_lose_to_the_front() {
        let dir = tempfile::tempdir().unwrap();
        let track = [dir.path().join("01.flac")];
        std::fs::write(dir.path().join("00 cd.jpg"), b"cd").unwrap();
        std::fs::write(dir.path().join("00 front.jpg"), b"front").unwrap();
        std::fs::write(dir.path().join("back.jpg"), b"back").unwrap();
        assert_eq!(folder_image(&track).unwrap(), b"front");
        std::fs::remove_file(dir.path().join("00 front.jpg")).unwrap();
        std::fs::write(dir.path().join("scan.webp"), b"webp").unwrap();
        assert_eq!(
            folder_image(&track).unwrap(),
            b"webp",
            "any image before disc and back scans"
        );
    }

    #[test]
    fn disc_folders_use_the_album_folder_image() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("CD1")).unwrap();
        std::fs::write(dir.path().join("cover.jpg"), b"cover").unwrap();
        let track = [dir.path().join("CD1").join("01.flac")];
        assert_eq!(folder_image(&track).unwrap(), b"cover");
        let plain = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(plain.path().join("Live")).unwrap();
        std::fs::write(plain.path().join("cover.jpg"), b"cover").unwrap();
        assert!(folder_image(&[plain.path().join("Live").join("01.flac")]).is_none());
    }
}
