//! Portable media references (PROTOCOL.md §8.3) for library tracks, and their
//! resolution back to something the engine can open.

use sha2::{Digest, Sha256};
use std::path::Path;
use tonearm_core::TrackId;
use tonearm_core::dsp::replaygain::GainTags;
use tonearm_core::model::{MediaKind, Provider, ProviderKind, Track};
use tonearm_library::Database;
use tonearm_remote::model::{ItemMeta, MediaHint, MediaRef, NewItem, Origin, SourceRef};

/// Protocol `kind` string for a provider kind.
pub fn kind_name(k: ProviderKind) -> &'static str {
    k.as_str()
}

/// `server` key: first 8 bytes of SHA-256 of the provider's identity, in hex.
/// For local folders the identity is the first root path (machine-specific by
/// nature; other devices fall back to the path hint).
pub fn server_key(p: &Provider) -> String {
    let identity = p
        .config
        .get("base_url")
        .or_else(|| p.config.pointer("/roots/0/path"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("provider-{}", p.id.0));
    let digest = Sha256::digest(identity.trim_end_matches('/').as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Builds a queue item for a library track.
pub fn new_item(p: &Provider, t: &Track) -> NewItem {
    NewItem {
        media: MediaRef {
            source: SourceRef {
                kind: kind_name(p.kind).to_owned(),
                server: server_key(p),
            },
            id: t.remote_id.clone(),
            hint: MediaHint {
                path: t.path.clone(),
                isrc: t.isrc.clone(),
                mbid: t.mbid.clone(),
            },
        },
        meta: ItemMeta {
            title: t.title.clone(),
            artist: (!t.artist_display.is_empty()).then(|| t.artist_display.clone()),
            album: t.album_title.clone(),
            duration_ms: t.duration_ms,
            art: None,
            unavailable: false,
        },
        origin: Origin::User,
    }
}

/// Something the engine can open, plus the library track when known (for history).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Resolved {
    pub locator: String,
    pub extension: Option<String>,
    pub track: Option<TrackId>,
    /// ReplayGain tags of the library track (none for files outside the library).
    pub gain: GainTags,
    /// The track belongs to an audiobook library (skip silence "audiobooks only").
    pub audiobook: bool,
}

fn gain_tags(t: &Track) -> GainTags {
    let rg = &t.replay_gain;
    GainTags {
        track_gain_db: rg.track_gain_db.map(|v| v as f32),
        track_peak: rg.track_peak.map(|v| v as f32),
        album_gain_db: rg.album_gain_db.map(|v| v as f32),
        album_peak: rg.album_peak.map(|v| v as f32),
        r128_track: None,
        r128_album: None,
    }
}

/// Turns media references into playable locators.
pub trait Resolver: Send + Sync + 'static {
    fn resolve(&self, media: &MediaRef) -> Option<Resolved>;

    /// Like [`resolve`](Self::resolve), also using the item's metadata to
    /// find the same recording elsewhere when its own source is not here.
    fn resolve_item(&self, media: &MediaRef, _meta: &ItemMeta) -> Option<Resolved> {
        self.resolve(media)
    }
}

/// Resolves against the library (local providers), then falls back to the path hint.
#[derive(Debug, Clone)]
pub struct LibraryResolver {
    db: std::sync::Arc<Database>,
    secrets: Option<std::sync::Arc<crate::sources::SecretStore>>,
}

impl LibraryResolver {
    pub fn new(db: std::sync::Arc<Database>) -> Self {
        LibraryResolver { db, secrets: None }
    }

    /// Also resolves tracks of remote providers, using their stored secrets.
    pub fn with_secrets(
        db: std::sync::Arc<Database>,
        secrets: std::sync::Arc<crate::sources::SecretStore>,
    ) -> Self {
        LibraryResolver {
            db,
            secrets: Some(secrets),
        }
    }
}

fn file(path: &str, track: Option<TrackId>) -> Option<Resolved> {
    let p = Path::new(path);
    p.is_file().then(|| Resolved {
        locator: path.to_owned(),
        extension: p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase),
        track,
        ..Resolved::default()
    })
}

impl LibraryResolver {
    /// A playable locator for a library track of provider `p`.
    fn track(&self, p: &Provider, t: &Track) -> Option<Resolved> {
        let audiobook = t.library_id.is_some_and(|lib| {
            self.db.libraries(p.id).is_ok_and(|ls| {
                ls.iter()
                    .any(|l| l.id == lib && l.media_kind == MediaKind::Audiobook)
            })
        });
        let extra = |r: Resolved| Resolved {
            gain: gain_tags(t),
            audiobook,
            ..r
        };
        if p.kind == ProviderKind::Local {
            return t
                .path
                .as_deref()
                .and_then(|path| file(path, Some(t.id)))
                .map(extra);
        }
        let secret = self
            .secrets
            .as_ref()
            .zip(p.secret_ref.as_deref())
            .and_then(|(s, key)| s.get(key));
        crate::sources::stream_locator(p, secret.as_deref(), t).map(|locator| {
            extra(Resolved {
                locator,
                extension: match crate::sources::stream_quality(p) {
                    crate::sources::StreamQuality::Mp3(_) => Some("mp3".into()),
                    crate::sources::StreamQuality::Original => t.format.container.clone(),
                },
                track: Some(t.id),
                ..Resolved::default()
            })
        })
    }

    /// The same recording in this device's library (another source).
    fn equivalent(&self, media: &MediaRef, meta: &ItemMeta) -> Option<Resolved> {
        let t = self
            .db
            .find_equivalent(&tonearm_library::Equivalent {
                mbid: media.hint.mbid.as_deref(),
                isrc: media.hint.isrc.as_deref(),
                title: &meta.title,
                artist: meta.artist.as_deref(),
                album: meta.album.as_deref(),
                duration_ms: meta.duration_ms,
            })
            .ok()??;
        let p = self.db.get_provider(t.provider_id).ok()?;
        self.track(&p, &t)
    }
}

impl Resolver for LibraryResolver {
    fn resolve(&self, media: &MediaRef) -> Option<Resolved> {
        if let Ok(providers) = self.db.providers() {
            for p in providers.iter().filter(|p| {
                kind_name(p.kind) == media.source.kind && server_key(p) == media.source.server
            }) {
                let Ok(Some(t)) = self.db.find_track(p.id, &media.id) else {
                    continue;
                };
                if let Some(r) = self.track(p, &t) {
                    return Some(r);
                }
            }
        }
        // Path hint: another device's local file that also exists here, or a
        // file outside the library.
        media.hint.path.as_deref().and_then(|p| file(p, None))
    }

    fn resolve_item(&self, media: &MediaRef, meta: &ItemMeta) -> Option<Resolved> {
        self.resolve(media).or_else(|| self.equivalent(media, meta))
    }
}
