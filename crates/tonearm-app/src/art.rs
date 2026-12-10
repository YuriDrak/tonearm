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
/// Images larger than this are not decoded (corrupt or hostile files).
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Artwork {
    db: Arc<Database>,
    secrets: Arc<SecretStore>,
    dir: PathBuf,
    client: Client,
}

const FOLDER_NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart"];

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

/// An image file in the album's folder.
fn folder_image(track: &Path) -> Option<Vec<u8>> {
    let dir = track.parent()?;
    let mut images: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png"))
        })
        .collect();
    let rank = |p: &PathBuf| {
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        FOLDER_NAMES
            .iter()
            .position(|n| *n == stem)
            .unwrap_or(FOLDER_NAMES.len())
    };
    images.sort_by_key(|p| (rank(p), p.clone()));
    std::fs::read(images.first()?).ok()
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

    fn missing_marker(&self, album: AlbumId) -> PathBuf {
        self.dir.join(format!("a{}.none", album.0))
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
                let track = PathBuf::from(info.track_path?);
                embedded(&track).or_else(|| folder_image(&track))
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
        std::fs::write(dir.path().join("zzz.jpg"), b"z").unwrap();
        std::fs::write(dir.path().join("Folder.JPG"), b"folder").unwrap();
        std::fs::write(dir.path().join("cover.png"), b"cover").unwrap();
        assert_eq!(folder_image(&dir.path().join("01.flac")).unwrap(), b"cover");
        std::fs::remove_file(dir.path().join("cover.png")).unwrap();
        assert_eq!(
            folder_image(&dir.path().join("01.flac")).unwrap(),
            b"folder"
        );
    }
}
