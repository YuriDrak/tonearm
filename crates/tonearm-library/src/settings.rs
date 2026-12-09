//! Typed settings storage (schema in `tonearm_core::settings`).

use crate::db::Database;
use crate::error::{LibraryError, Result};
use crate::sql::now_ms;
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use tonearm_core::settings::Key;

impl Database {
    /// Stored value, or the key's default if absent, unreadable or invalid.
    pub fn setting<T: Serialize + DeserializeOwned>(&self, key: &Key<T>) -> Result<T> {
        let raw: Option<String> = self.read(|c| {
            Ok(c.query_row(
                "SELECT value FROM setting WHERE key = ?1",
                [key.name],
                |r| r.get(0),
            )
            .optional()?)
        })?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<T>(&s).ok())
            .filter(|v| key.is_valid(v))
            .unwrap_or_else(|| key.default_value()))
    }

    pub fn set_setting<T: Serialize + DeserializeOwned>(
        &self,
        key: &Key<T>,
        value: &T,
    ) -> Result<()> {
        if !key.is_valid(value) {
            return Err(LibraryError::InvalidSetting(key.name));
        }
        let json = serde_json::to_string(value)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO setting (key, value, scope, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value, scope = excluded.scope,
                    updated_at = excluded.updated_at",
                params![key.name, json, key.scope.as_str(), now_ms()],
            )?;
            Ok(())
        })
    }

    /// Removes a stored value so the default applies again.
    pub fn reset_setting<T: Serialize + DeserializeOwned>(&self, key: &Key<T>) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM setting WHERE key = ?1", [key.name])?;
            Ok(())
        })
    }
}
