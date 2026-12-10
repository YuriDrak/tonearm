//! Saved play queues (A03 §3). The library stores them; the app owns their
//! meaning: items and state are JSON documents it serialises.

use crate::db::Database;
use crate::error::{LibraryError, Result};
use rusqlite::{OptionalExtension, params};
use tonearm_core::TimestampMs;

/// A queue as stored: items in original order plus an optional play order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredQueue {
    /// `None` for a queue that was never saved.
    pub id: Option<i64>,
    pub name: String,
    /// App-owned JSON (current item, position, modes…).
    pub state: serde_json::Value,
    /// Items as JSON, in original order.
    pub items: Vec<serde_json::Value>,
    /// Play order when shuffled: `play_order[k]` is the original index played k-th.
    pub play_order: Option<Vec<u32>>,
}

/// One row of the saved-queues list.
#[derive(Debug, Clone, PartialEq)]
pub struct QueueSummary {
    pub id: i64,
    pub name: String,
    pub items: u32,
    pub active: bool,
    pub updated_at: TimestampMs,
}

impl Database {
    /// Saves `q` (inserting it when `id` is `None`), replaces its items and
    /// makes it the active queue. Returns its id.
    pub fn save_queue(&self, q: &StoredQueue, now: TimestampMs) -> Result<i64> {
        if let Some(order) = &q.play_order {
            let mut seen = vec![false; q.items.len()];
            let valid = order.len() == q.items.len()
                && order.iter().all(|&i| {
                    let i = i as usize;
                    i < seen.len() && !std::mem::replace(&mut seen[i], true)
                });
            if !valid {
                return Err(LibraryError::Invalid(
                    "play order is not a permutation of the items".into(),
                ));
            }
        }
        self.write(|tx| {
            tx.execute("UPDATE play_queue SET active = 0 WHERE active = 1", [])?;
            let state = q.state.to_string();
            let id = match q.id {
                Some(id) => {
                    let n = tx.execute(
                        "UPDATE play_queue SET name = ?2, state = ?3, updated_at = ?4, active = 1 WHERE id = ?1",
                        params![id, q.name, state, now],
                    )?;
                    if n == 0 {
                        return Err(LibraryError::NotFound { what: "queue", id });
                    }
                    tx.execute("DELETE FROM play_queue_item WHERE queue_id = ?1", [id])?;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO play_queue (name, created_at, updated_at, active, state) VALUES (?1, ?2, ?2, 1, ?3)",
                        params![q.name, now, state],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            let mut play_pos = vec![None; q.items.len()];
            if let Some(order) = &q.play_order {
                for (k, &i) in order.iter().enumerate() {
                    play_pos[i as usize] = Some(k as i64);
                }
            }
            let mut ins = tx.prepare_cached(
                "INSERT INTO play_queue_item (queue_id, ord, play_ord, item) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (i, item) in q.items.iter().enumerate() {
                ins.execute(params![id, i as i64, play_pos[i], item.to_string()])?;
            }
            Ok(id)
        })
    }

    /// Updates only the state document (cheap: position and current item change often).
    pub fn save_queue_state(
        &self,
        id: i64,
        state: &serde_json::Value,
        now: TimestampMs,
    ) -> Result<()> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE play_queue SET state = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, state.to_string(), now],
            )?;
            if n == 0 {
                return Err(LibraryError::NotFound { what: "queue", id });
            }
            Ok(())
        })
    }

    /// Loads a queue by id.
    pub fn load_queue(&self, id: i64) -> Result<StoredQueue> {
        self.read_tx(|c| {
            let (name, state): (String, String) = c
                .query_row(
                    "SELECT name, state FROM play_queue WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or(LibraryError::NotFound { what: "queue", id })?;
            let mut s = c.prepare_cached(
                "SELECT play_ord, item FROM play_queue_item WHERE queue_id = ?1 ORDER BY ord",
            )?;
            let rows = s.query_map([id], |r| {
                Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut items = Vec::new();
            let mut play: Vec<(i64, u32)> = Vec::new();
            let mut shuffled = true;
            for (i, row) in rows.enumerate() {
                let (play_ord, json) = row?;
                items.push(serde_json::from_str(&json)?);
                match play_ord {
                    Some(p) => play.push((p, i as u32)),
                    None => shuffled = false,
                }
            }
            let play_order = (shuffled && !items.is_empty()).then(|| {
                play.sort_unstable();
                play.into_iter().map(|(_, i)| i).collect()
            });
            Ok(StoredQueue {
                id: Some(id),
                name,
                state: serde_json::from_str(&state)?,
                items,
                play_order,
            })
        })
    }

    /// The active queue, if any.
    pub fn active_queue(&self) -> Result<Option<StoredQueue>> {
        let id = self.read(|c| {
            Ok(
                c.query_row("SELECT id FROM play_queue WHERE active = 1", [], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?,
            )
        })?;
        id.map(|id| self.load_queue(id)).transpose()
    }

    /// Saved queues, most recently updated first.
    pub fn queues(&self) -> Result<Vec<QueueSummary>> {
        self.read(|c| {
            let mut s = c.prepare_cached(
                "SELECT q.id, q.name, q.active, q.updated_at,
                        (SELECT COUNT(*) FROM play_queue_item i WHERE i.queue_id = q.id)
                 FROM play_queue q ORDER BY q.updated_at DESC, q.id DESC",
            )?;
            let rows = s.query_map([], |r| {
                Ok(QueueSummary {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    active: r.get::<_, i64>(2)? == 1,
                    updated_at: r.get(3)?,
                    items: r.get::<_, i64>(4)? as u32,
                })
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Makes `id` the active queue.
    pub fn activate_queue(&self, id: i64, now: TimestampMs) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE play_queue SET active = 0 WHERE active = 1", [])?;
            let n = tx.execute(
                "UPDATE play_queue SET active = 1, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            if n == 0 {
                return Err(LibraryError::NotFound { what: "queue", id });
            }
            Ok(())
        })
    }

    pub fn delete_queue(&self, id: i64) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM play_queue WHERE id = ?1", [id])? > 0))
    }

    /// Keeps the `keep` most recent queues (the active one always survives).
    /// Returns how many were deleted.
    pub fn prune_queues(&self, keep: u32) -> Result<usize> {
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM play_queue WHERE active = 0 AND id NOT IN (
                    SELECT id FROM play_queue ORDER BY active DESC, updated_at DESC, id DESC LIMIT ?1)",
                [keep.max(1)],
            )?)
        })
    }
}
