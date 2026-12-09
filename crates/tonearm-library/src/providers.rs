//! Providers and their libraries (A01 §2).

use crate::db::Database;
use crate::error::{LibraryError, Result};
use crate::sql::now_ms;
use rusqlite::{OptionalExtension, Row, params};
use tonearm_core::model::{MediaKind, NewProvider, Provider, ProviderFlags, SourceLibrary};
use tonearm_core::text::norm;
use tonearm_core::{LibraryId, ProviderId};

const PROVIDER_COLS: &str = "id, kind, name, display_order, config, secret_ref, wifi_only, auto_image_cache, \
                             auto_offline_cache, auto_playlist_import, created_at";

fn map_provider(r: &Row<'_>) -> rusqlite::Result<Provider> {
    let kind: String = r.get(1)?;
    let config: String = r.get(4)?;
    Ok(Provider {
        id: ProviderId(r.get(0)?),
        kind: kind.parse().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
        })?,
        name: r.get(2)?,
        display_order: r.get(3)?,
        config: serde_json::from_str(&config).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?,
        secret_ref: r.get(5)?,
        flags: ProviderFlags {
            wifi_only: r.get(6)?,
            auto_image_cache: r.get(7)?,
            auto_offline_cache: r.get(8)?,
            auto_playlist_import: r.get(9)?,
        },
        created_at: r.get(10)?,
    })
}

fn map_library(r: &Row<'_>) -> rusqlite::Result<SourceLibrary> {
    let kind: String = r.get(4)?;
    Ok(SourceLibrary {
        id: LibraryId(r.get(0)?),
        provider_id: ProviderId(r.get(1)?),
        remote_id: r.get(2)?,
        name: r.get(3)?,
        media_kind: kind.parse().unwrap_or(MediaKind::Music),
        excluded: r.get(5)?,
        auto_cache: r.get(6)?,
    })
}

impl Database {
    /// Adds a provider at the end of the display order.
    pub fn create_provider(&self, p: &NewProvider) -> Result<Provider> {
        let name = norm(&p.name);
        if name.is_empty() {
            return Err(tonearm_core::CoreError::invalid("name", "empty").into());
        }
        let id = self.write(|tx| {
            let order: i64 = tx.query_row("SELECT COALESCE(MAX(display_order) + 1, 0) FROM provider", [], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO provider (kind, name, display_order, config, secret_ref, wifi_only, auto_image_cache,
                                       auto_offline_cache, auto_playlist_import, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    p.kind.as_str(),
                    name,
                    order,
                    serde_json::to_string(&p.config)?,
                    p.secret_ref,
                    p.flags.wifi_only,
                    p.flags.auto_image_cache,
                    p.flags.auto_offline_cache,
                    p.flags.auto_playlist_import,
                    now_ms()
                ],
            )?;
            Ok(ProviderId(tx.last_insert_rowid()))
        })?;
        self.get_provider(id)
    }

    pub fn get_provider(&self, id: ProviderId) -> Result<Provider> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {PROVIDER_COLS} FROM provider WHERE id = ?1"),
                [id.0],
                map_provider,
            )
            .optional()?
            .ok_or(LibraryError::NotFound {
                what: "provider",
                id: id.0,
            })
        })
    }

    pub fn providers(&self) -> Result<Vec<Provider>> {
        self.read(|c| {
            let mut s = c.prepare_cached(&format!(
                "SELECT {PROVIDER_COLS} FROM provider ORDER BY display_order, id"
            ))?;
            Ok(s.query_map([], map_provider)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Updates name, config, secret reference and flags (not kind).
    pub fn update_provider(&self, p: &Provider) -> Result<()> {
        let n = self.write(|tx| {
            Ok(tx.execute(
                "UPDATE provider SET name = ?2, config = ?3, secret_ref = ?4, wifi_only = ?5, auto_image_cache = ?6,
                                     auto_offline_cache = ?7, auto_playlist_import = ?8
                 WHERE id = ?1",
                params![
                    p.id.0,
                    norm(&p.name),
                    serde_json::to_string(&p.config)?,
                    p.secret_ref,
                    p.flags.wifi_only,
                    p.flags.auto_image_cache,
                    p.flags.auto_offline_cache,
                    p.flags.auto_playlist_import
                ],
            )?)
        })?;
        if n == 0 {
            Err(LibraryError::NotFound {
                what: "provider",
                id: p.id.0,
            })
        } else {
            Ok(())
        }
    }

    /// Sets the display order to the given sequence of IDs (drag-to-reorder, A01 §2.1).
    pub fn reorder_providers(&self, order: &[ProviderId]) -> Result<()> {
        self.write(|tx| {
            for (i, id) in order.iter().enumerate() {
                tx.execute(
                    "UPDATE provider SET display_order = ?2 WHERE id = ?1",
                    params![id.0, i as i64],
                )?;
            }
            Ok(())
        })
    }

    /// Deletes a provider and, by cascade, its libraries, tracks, albums,
    /// artists, genres, user data and history. The caller removes its secret.
    pub fn delete_provider(&self, id: ProviderId) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM provider WHERE id = ?1", [id.0])? > 0))
    }

    pub fn upsert_library(
        &self,
        provider: ProviderId,
        remote_id: &str,
        name: &str,
        media_kind: MediaKind,
    ) -> Result<SourceLibrary> {
        self.write(|tx| {
            Ok(tx.query_row(
                "INSERT INTO source_library (provider_id, remote_id, name, media_kind) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (provider_id, remote_id) DO UPDATE SET name = excluded.name, media_kind = excluded.media_kind
                 RETURNING id, provider_id, remote_id, name, media_kind, excluded, auto_cache",
                params![provider.0, remote_id, norm(name), media_kind.as_str()],
                map_library,
            )?)
        })
    }

    pub fn set_library_flags(&self, id: LibraryId, excluded: bool, auto_cache: bool) -> Result<()> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE source_library SET excluded = ?2, auto_cache = ?3 WHERE id = ?1",
                params![id.0, excluded, auto_cache],
            )?;
            if n == 0 {
                Err(LibraryError::NotFound {
                    what: "library",
                    id: id.0,
                })
            } else {
                Ok(())
            }
        })
    }

    pub fn libraries(&self, provider: ProviderId) -> Result<Vec<SourceLibrary>> {
        self.read(|c| {
            let mut s = c.prepare_cached(
                "SELECT id, provider_id, remote_id, name, media_kind, excluded, auto_cache
                 FROM source_library WHERE provider_id = ?1 ORDER BY name",
            )?;
            Ok(s.query_map([provider.0], map_library)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }
}
