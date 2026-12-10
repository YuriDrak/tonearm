//! Processing profiles and per-output settings (schema v5, spec A16.1).

use crate::db::Database;
use crate::error::Result;
use crate::sql::now_ms;
use rusqlite::{OptionalExtension, params};
use tonearm_core::dsp::DspConfig;

/// A named profile.
#[derive(Debug, Clone, PartialEq)]
pub struct DspProfile {
    pub id: i64,
    pub name: String,
    pub config: DspConfig,
    pub updated_at: i64,
}

/// One output's working settings.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputDsp {
    pub output_key: String,
    pub label: String,
    pub config: DspConfig,
    pub profile_id: Option<i64>,
    pub bypass: bool,
}

fn decode(raw: &str) -> DspConfig {
    match serde_json::from_str::<DspConfig>(raw) {
        Ok(c) => c.clamped(),
        Err(e) => {
            tracing::warn!(error = %e, "unreadable DSP profile; using defaults");
            DspConfig::default()
        }
    }
}

impl Database {
    pub fn dsp_profiles(&self) -> Result<Vec<DspProfile>> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT id, name, data, updated_at FROM dsp_profile ORDER BY name COLLATE NOCASE",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, name, data, updated_at) = row?;
                out.push(DspProfile {
                    id,
                    name,
                    config: decode(&data),
                    updated_at,
                });
            }
            Ok(out)
        })
    }

    pub fn dsp_profile(&self, id: i64) -> Result<Option<DspProfile>> {
        Ok(self.dsp_profiles()?.into_iter().find(|p| p.id == id))
    }

    /// Creates or overwrites the profile called `name`; returns its id.
    pub fn save_dsp_profile(&self, name: &str, cfg: &DspConfig) -> Result<i64> {
        let data = serde_json::to_string(&cfg.clamped())?;
        let now = now_ms();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO dsp_profile (name, data, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (name) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
                params![name.trim(), data, now],
            )?;
            Ok(tx.query_row(
                "SELECT id FROM dsp_profile WHERE name = ?1",
                [name.trim()],
                |r| r.get(0),
            )?)
        })
    }

    /// Updates an existing profile's settings ("Save" on a loaded profile).
    pub fn update_dsp_profile(&self, id: i64, cfg: &DspConfig) -> Result<bool> {
        let data = serde_json::to_string(&cfg.clamped())?;
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE dsp_profile SET data = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, data, now_ms()],
            )? > 0)
        })
    }

    pub fn rename_dsp_profile(&self, id: i64, name: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE dsp_profile SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, name.trim(), now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn delete_dsp_profile(&self, id: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE dsp_output SET profile_id = NULL WHERE profile_id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM dsp_profile WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn output_dsp(&self, key: &str) -> Result<Option<OutputDsp>> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT output_key, label, data, profile_id, bypass FROM dsp_output WHERE output_key = ?1",
                [key],
                |r| {
                    Ok(OutputDsp {
                        output_key: r.get(0)?,
                        label: r.get(1)?,
                        config: decode(&r.get::<_, String>(2)?),
                        profile_id: r.get(3)?,
                        bypass: r.get::<_, i64>(4)? != 0,
                    })
                },
            )
            .optional()?)
        })
    }

    pub fn output_dsps(&self) -> Result<Vec<OutputDsp>> {
        let keys: Vec<String> = self.read(|c| {
            let mut st = c.prepare("SELECT output_key FROM dsp_output ORDER BY label")?;
            let v = st
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<Vec<String>, _>>()?;
            Ok(v)
        })?;
        let mut out = Vec::new();
        for k in keys {
            if let Some(o) = self.output_dsp(&k)? {
                out.push(o);
            }
        }
        Ok(out)
    }

    pub fn set_output_dsp(&self, o: &OutputDsp) -> Result<()> {
        let data = serde_json::to_string(&o.config.clamped())?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO dsp_output (output_key, label, data, profile_id, bypass, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (output_key) DO UPDATE SET label = excluded.label, data = excluded.data,
                    profile_id = excluded.profile_id, bypass = excluded.bypass,
                    updated_at = excluded.updated_at",
                params![
                    o.output_key,
                    o.label,
                    data,
                    o.profile_id,
                    i64::from(o.bypass),
                    now_ms()
                ],
            )?;
            Ok(())
        })
    }
}
